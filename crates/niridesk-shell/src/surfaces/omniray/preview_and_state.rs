//! `Omni-Ray` icon caching, mode transitions, result refresh, and clipboard preview state machine.
//!
//! - **Responsibilities**: Lazy/prewarmed app icon loading, bounded cache invalidation, mode
//!   switches (`Apps`, `Clipboard`, `Windows`, `Commands`), and full result/preview rendering.
//! - **Explicitly does NOT touch**: Widget construction (`mod.rs`), keyboard dispatch (`input_handlers.rs`),
//!   or fuzzy query ranking (`query_engine/`).

use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::apps_and_store::load_snippets;
use niridesk_sys::db::ClipboardCategory;
use niridesk_sys::{DesktopAppEntry, MAX_CLIPBOARD_ENTRIES};

use super::clipboard_ops::MAX_OCR_IMAGE_BYTES;
use super::list_rendering::{
    decode_icon_bitmap_from_path, populate_omni_listbox, rasterize_app_icon_texture,
    render_preview_pane, resolve_app_icon_path, texture_from_decoded_bitmap,
};
use super::power_modes::{
    filter_cached_user_processes, list_user_processes, resolve_safe_home_dir,
    search_home_files_bounded,
};
use super::query_engine::{
    APP_ICON_CACHE_CAP, MAX_DISPLAY_RESULTS, OmniItem, PowerPrefix, build_omni_items_with_all,
    detect_power_prefix, effective_omni_mode,
};
use super::{OmniRaySurface, clipboard_category_label, icon_for_mode};
use crate::state::{OmniMode, ShellModel, now_epoch_ms};
use crate::surfaces::clear_box_children;

    /// Enqueue missing, non-symbolic desktop app icons into the shared single-flight queue,
    /// skipping already-cached, failed, or previously queued names and capping at
    /// `APP_ICON_CACHE_CAP`. Returns the number of newly queued icon names.
    pub(super) fn enqueue_missing_lazy_icons(
        items: &[OmniItem],
        cached_len: usize,
        is_cached: impl Fn(&str) -> bool,
        failed: &HashSet<String>,
        queue: &mut VecDeque<String>,
        queued: &mut HashSet<String>,
    ) -> usize {
        if cached_len >= APP_ICON_CACHE_CAP {
            return 0;
        }
        let mut added = 0usize;
        for item in items {
            if cached_len + queue.len() >= APP_ICON_CACHE_CAP {
                break;
            }
            let OmniItem::App(app) = item else {
                continue;
            };
            let Some(icon_name) = app.icon.as_deref() else {
                continue;
            };
            if icon_name.is_empty()
                || icon_name.ends_with("-symbolic")
                || is_cached(icon_name)
                || failed.contains(icon_name)
                || queued.contains(icon_name)
            {
                continue;
            }
            let owned = icon_name.to_string();
            queued.insert(owned.clone());
            queue.push_back(owned);
            added += 1;
        }
        added
    }

impl OmniRaySurface {
    pub(crate) fn prewarm_app_icons(&self, apps: &[DesktopAppEntry]) {
        {
            let mut known = self.known_app_icons.borrow_mut();
            known.clear();
            for app in apps {
                if let Some(icon_name) = app.icon.as_deref()
                    && !icon_name.is_empty()
                    && !icon_name.ends_with("-symbolic")
                {
                    known.insert(icon_name.to_string());
                }
            }
        }
        let Some(display) = gdk4::Display::default() else {
            return;
        };
        let theme = gtk4::IconTheme::for_display(&display);
        let mut cache = self.app_icon_cache.borrow_mut();
        let mut failed = self.failed_app_icons.borrow_mut();
        for app in apps {
            if cache.len() >= APP_ICON_CACHE_CAP {
                break;
            }
            let Some(icon_name) = app.icon.as_deref() else {
                continue;
            };
            if icon_name.is_empty()
                || icon_name.ends_with("-symbolic")
                || cache.contains_key(icon_name)
                || failed.contains(icon_name)
            {
                continue;
            }
            if let Some(tex) = rasterize_app_icon_texture(&theme, icon_name) {
                cache.insert(icon_name.to_string(), tex);
            } else if failed.len() < 512 {
                failed.insert(icon_name.to_string());
            }
        }
    }

    /// Lazily decode queued app icons off the GTK main thread via `gio::spawn_blocking` using a
    /// strict single-flight generation guard so rapid `refresh_results` bursts never stack SVG/PNG
    /// decoders or stall IPC dispatch.
    fn schedule_lazy_icons_for_items(&self, items: &[OmniItem]) {
        {
            let cache = self.app_icon_cache.borrow();
            let failed = self.failed_app_icons.borrow();
            let mut queue = self.lazy_icon_queue.borrow_mut();
            let mut queued = self.lazy_icon_queued.borrow_mut();
            enqueue_missing_lazy_icons(
                items,
                cache.len(),
                |name| cache.contains_key(name),
                &failed,
                &mut queue,
                &mut queued,
            );
        }
        let cur_gen = self.lazy_icon_gen.get();
        if self.lazy_icon_queue.borrow().is_empty() || self.lazy_icon_active_gen.get() == cur_gen {
            return;
        }
        self.lazy_icon_active_gen.set(cur_gen);
        let queue_rc = Rc::clone(&self.lazy_icon_queue);
        let queued_rc = Rc::clone(&self.lazy_icon_queued);
        let gen_rc = Rc::clone(&self.lazy_icon_gen);
        let active_gen_rc = Rc::clone(&self.lazy_icon_active_gen);
        let cache_rc = Rc::clone(&self.app_icon_cache);
        let failed_rc = Rc::clone(&self.failed_app_icons);
        glib::MainContext::default().spawn_local_with_priority(glib::Priority::LOW, async move {
            // Let the initial open frame and any tight toggle burst settle before decoding icons.
            glib::timeout_future_with_priority(glib::Priority::LOW, Duration::from_millis(25))
                .await;
            while gen_rc.get() == cur_gen {
                let Some(display) = gdk4::Display::default() else {
                    queue_rc.borrow_mut().clear();
                    queued_rc.borrow_mut().clear();
                    break;
                };
                let (next_icon, cache_full) = {
                    let cache = cache_rc.borrow();
                    if cache.len() >= APP_ICON_CACHE_CAP {
                        (None, true)
                    } else {
                        let failed = failed_rc.borrow();
                        let mut queue = queue_rc.borrow_mut();
                        let mut queued = queued_rc.borrow_mut();
                        let mut picked = None;
                        while let Some(name) = queue.pop_front() {
                            queued.remove(&name);
                            if !cache.contains_key(&name) && !failed.contains(&name) {
                                picked = Some(name);
                                break;
                            }
                        }
                        (picked, false)
                    }
                };
                if cache_full {
                    queue_rc.borrow_mut().clear();
                    queued_rc.borrow_mut().clear();
                    break;
                }
                let Some(icon_name) = next_icon else {
                    break;
                };
                let path = resolve_app_icon_path(&gtk4::IconTheme::for_display(&display), &icon_name);
                let Some(path) = path else {
                    let mut failed = failed_rc.borrow_mut();
                    if failed.len() < 512 {
                        failed.insert(icon_name);
                    }
                    continue;
                };
                let decoded = gio::spawn_blocking(move || decode_icon_bitmap_from_path(&path))
                    .await
                    .ok()
                    .flatten();
                if gen_rc.get() != cur_gen {
                    break;
                }
                if let Some(bmp) = decoded {
                    let mut cache = cache_rc.borrow_mut();
                    if cache.len() < APP_ICON_CACHE_CAP {
                        cache.insert(icon_name, texture_from_decoded_bitmap(bmp));
                    }
                } else {
                    let mut failed = failed_rc.borrow_mut();
                    if failed.len() < 512 {
                        failed.insert(icon_name);
                    }
                }
            }
            if active_gen_rc.get() == cur_gen {
                active_gen_rc.set(0);
                if cache_rc.borrow().len() >= APP_ICON_CACHE_CAP {
                    queue_rc.borrow_mut().clear();
                    queued_rc.borrow_mut().clear();
                }
            }
        });
    }

    /// Synchronize cached desktop app icons when `DesktopAppsUpdated` arrives dynamically
    /// (e.g. after `pacman -S` / Flatpak install/removal), pruning uninstalled icons without
    /// eagerly rasterizing icons offscreen before Omni-Ray is opened.
    pub(crate) fn sync_desktop_apps_icons(&self, apps: &[DesktopAppEntry]) {
        let mut active_set: HashSet<&str> = HashSet::new();
        let mut active_ordered: Vec<&str> = Vec::new();
        for app in apps {
            if let Some(icon_name) = app.icon.as_deref()
                && !icon_name.is_empty()
                && !icon_name.ends_with("-symbolic")
                && active_set.insert(icon_name)
            {
                active_ordered.push(icon_name);
            }
        }

        {
            let mut known = self.known_app_icons.borrow_mut();
            known.clear();
            for k in &active_ordered {
                known.insert((*k).to_string());
            }
        }

        let next = self.lazy_icon_gen.get().wrapping_add(1).max(1);
        self.lazy_icon_gen.set(next);
        self.lazy_icon_active_gen.set(0);
        self.lazy_icon_queue.borrow_mut().clear();
        self.lazy_icon_queued.borrow_mut().clear();
        {
            let mut cache = self.app_icon_cache.borrow_mut();
            let mut failed = self.failed_app_icons.borrow_mut();
            cache.retain_active(&active_set);
            failed.retain(|k| active_set.contains(k.as_str()));
        }
        self.invalidate_render_cache();
    }

    pub(crate) fn invalidate_render_cache(&self) {
        *self.last_render_key.borrow_mut() = None;
    }

    pub fn clear_transient_caches(&self) {
        self.disarm_sigkill();
        self.ocr_gen.set(self.ocr_gen.get().wrapping_add(1));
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
                        model
                            .store
                            .get_clipboard_payload(row.id)
                            .ok()
                            .flatten()
                            .map(|b| String::from_utf8_lossy(&b).into_owned())
                            .or(row.text_preview)
                    } else {
                        None
                    }
                });
            *self.latest_clipboard_text.borrow_mut() = clip_text;
        }
        if prefix == PowerPrefix::File {
            let file_q = q_str.trim_start_matches('.').trim().to_string();
            let needs_scan = self.last_file_query.borrow().as_deref() != Some(file_q.as_str());
            if needs_scan {
                *self.last_file_query.borrow_mut() = Some(file_q.clone());
                let this_gen = self.file_search_gen.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(home) = resolve_safe_home_dir() {
                    let gen_arc = Arc::clone(&self.file_search_gen);
                    let results_rc = Rc::clone(&self.file_results);
                    let lb_rc = self.listbox.clone();
                    let items_rc = Rc::clone(&self.items);
                    let prev_rc = self.preview_box.clone();
                    let loc_rc = Rc::clone(&self.locale);
                    let tex_rc = Rc::clone(&self.tex_cache);
                    let icons_rc = Rc::clone(&self.app_icon_cache);
                    let entry_rc = self.search_entry.clone();
                    let mode_rc = Rc::clone(&self.mode);
                    let rail_rc = Rc::clone(&self.current_rail_style);
                    let armed_rc = Rc::clone(&self.sigkill_armed_pid);
                    let ctx_base = self.preview_ctx_base.clone();
                    let tx_c = self.ui_tx.clone();
                    let apps_empty: Vec<DesktopAppEntry> = Vec::new();
                    glib::spawn_future_local(async move {
                        let gen_bg = Arc::clone(&gen_arc);
                        let hits = gio::spawn_blocking(move || {
                            search_home_files_bounded(
                                &home,
                                &file_q,
                                &gen_bg,
                                this_gen,
                                MAX_DISPLAY_RESULTS,
                            )
                        })
                        .await
                        .unwrap_or_default();
                        if gen_arc.load(Ordering::Relaxed) != this_gen {
                            return;
                        }
                        *results_rc.borrow_mut() = hits.clone();
                        let next_items: Vec<OmniItem> =
                            hits.into_iter().map(OmniItem::File).collect();
                        let l = loc_rc.get();
                        let app_icons = icons_rc.borrow();
                        populate_omni_listbox(
                            &lb_rc,
                            &next_items,
                            &apps_empty,
                            &app_icons,
                            l,
                            now_epoch_ms(),
                            armed_rc.get(),
                            &tx_c,
                        );
                        *items_rc.borrow_mut() = next_items;
                        if let Some(first_row) = lb_rc.row_at_index(0) {
                            lb_rc.select_row(Some(&first_row));
                        }
                        let mut ctx = ctx_base;
                        ctx.current_rail_style = rail_rc.get();
                        ctx.sigkill_armed_pid = armed_rc.get();
                        let borrowed = items_rc.borrow();
                        let raw_q = entry_rc.text();
                        let trimmed_q = raw_q.trim();
                        render_preview_pane(
                            &prev_rc,
                            borrowed.first(),
                            None,
                            None,
                            effective_omni_mode(mode_rc.get(), trimmed_q),
                            trimmed_q.is_empty(),
                            l,
                            &tex_rc,
                            &app_icons,
                            &tx_c,
                            &ctx,
                        );
                    });
                } else {
                    self.file_results.borrow_mut().clear();
                }
            }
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
                let this_gen = self.proc_refresh_gen.fetch_add(1, Ordering::Relaxed) + 1;
                let gen_arc = Arc::clone(&self.proc_refresh_gen);
                let proc_rc = Rc::clone(&self.proc_results);
                let at_rc = Rc::clone(&self.proc_snapshot_at);
                let lb_rc = self.listbox.clone();
                let items_rc = Rc::clone(&self.items);
                let prev_rc = self.preview_box.clone();
                let loc_rc = Rc::clone(&self.locale);
                let tex_rc = Rc::clone(&self.tex_cache);
                let icons_rc = Rc::clone(&self.app_icon_cache);
                let entry_rc = self.search_entry.clone();
                let mode_rc = Rc::clone(&self.mode);
                let rail_rc = Rc::clone(&self.current_rail_style);
                let armed_rc = Rc::clone(&self.sigkill_armed_pid);
                let ctx_base = self.preview_ctx_base.clone();
                let tx_c = self.ui_tx.clone();
                let apps_empty: Vec<DesktopAppEntry> = Vec::new();
                glib::spawn_future_local(async move {
                    let snapshot = gio::spawn_blocking(|| list_user_processes("", usize::MAX))
                        .await
                        .unwrap_or_default();
                    if gen_arc.load(Ordering::Relaxed) != this_gen {
                        return;
                    }
                    at_rc.set(Some(Instant::now()));
                    *proc_rc.borrow_mut() = snapshot;
                    let raw_q = entry_rc.text();
                    let trimmed_q = raw_q.trim();
                    let cur_mode = effective_omni_mode(mode_rc.get(), trimmed_q);
                    if detect_power_prefix(cur_mode, trimmed_q) != PowerPrefix::Process {
                        return;
                    }
                    let proc_q = trimmed_q.trim_start_matches('!').trim();
                    let next_items: Vec<OmniItem> = {
                        let cached = proc_rc.borrow();
                        filter_cached_user_processes(&cached, proc_q, MAX_DISPLAY_RESULTS)
                            .into_iter()
                            .map(OmniItem::Process)
                            .collect()
                    };
                    let l = loc_rc.get();
                    let app_icons = icons_rc.borrow();
                    populate_omni_listbox(
                        &lb_rc,
                        &next_items,
                        &apps_empty,
                        &app_icons,
                        l,
                        now_epoch_ms(),
                        armed_rc.get(),
                        &tx_c,
                    );
                    *items_rc.borrow_mut() = next_items;
                    if let Some(first_row) = lb_rc.row_at_index(0) {
                        lb_rc.select_row(Some(&first_row));
                    }
                    let mut ctx = ctx_base;
                    ctx.current_rail_style = rail_rc.get();
                    ctx.sigkill_armed_pid = armed_rc.get();
                    let borrowed = items_rc.borrow();
                    render_preview_pane(
                        &prev_rc,
                        borrowed.first(),
                        None,
                        None,
                        cur_mode,
                        trimmed_q.is_empty(),
                        l,
                        &tex_rc,
                        &app_icons,
                        &tx_c,
                        &ctx,
                    );
                });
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
                let sc = self.list_scroller.clone();
                glib::idle_add_local_once(move || {
                    let adj = sc.vadjustment();
                    let max_v = (adj.upper() - adj.page_size()).max(adj.lower());
                    adj.set_value(prev_scroll.clamp(adj.lower(), max_v));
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
