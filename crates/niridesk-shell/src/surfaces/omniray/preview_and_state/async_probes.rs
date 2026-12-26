//! Background file (`.`) and process (`!`) prefix workers for `OmniRaySurface`.
//!
//! - **What this file owns**: `spawn_file_prefix_scan` and `spawn_process_prefix_scan`.
//! - **Does NOT own**: Icon caching (`icons.rs`) or synchronous refresh (`mod.rs`).
//! - **Lifecycle safety**: Downgrades `listbox`, `preview_box`, and `search_entry` inside async
//!   tasks and re-checks active prefix + generation before mutating the UI.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use gtk4::prelude::*;
use niridesk_sys::DesktopAppEntry;

use super::super::OmniRaySurface;
use super::super::list_rendering::{populate_omni_listbox, render_preview_pane};
use super::super::power_modes::{
    filter_cached_user_processes, list_user_processes, resolve_safe_home_dir,
    search_home_files_bounded,
};
use super::super::query_engine::{
    MAX_DISPLAY_RESULTS, OmniItem, PowerPrefix, detect_power_prefix, effective_omni_mode,
};
use crate::state::now_epoch_ms;

/// Matches `power_modes::proc_list::MAX_PROC_SNAPSHOT_ITEMS` so background `/proc` refreshes
/// stay strictly bounded (the underlying enumerator also enforces `MAX_PROC_SCAN_ENTRIES`).
const MAX_PROC_SNAPSHOT_ITEMS: usize = 2_048;

impl OmniRaySurface {
    pub(super) fn spawn_file_prefix_scan(&self, q_str: &str) {
        let file_q = q_str.trim_start_matches('.').trim().to_string();
        let needs_scan = self.last_file_query.borrow().as_deref() != Some(file_q.as_str());
        if !needs_scan {
            return;
        }
        *self.last_file_query.borrow_mut() = Some(file_q.clone());
        let this_gen = self.file_search_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let Some(home) = resolve_safe_home_dir() else {
            self.file_results.borrow_mut().clear();
            return;
        };

        let gen_arc = Arc::clone(&self.file_search_gen);
        let results_rc = Rc::clone(&self.file_results);
        let lb_weak = self.listbox.downgrade();
        let items_rc = Rc::clone(&self.items);
        let prev_weak = self.preview_box.downgrade();
        let loc_rc = Rc::clone(&self.locale);
        let tex_rc = Rc::clone(&self.tex_cache);
        let icons_rc = Rc::clone(&self.app_icon_cache);
        let entry_weak = self.search_entry.downgrade();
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
            let (Some(lb_rc), Some(prev_rc), Some(entry_rc)) =
                (lb_weak.upgrade(), prev_weak.upgrade(), entry_weak.upgrade())
            else {
                return;
            };
            let raw_q = entry_rc.text();
            let trimmed_q = raw_q.trim();
            let cur_mode = effective_omni_mode(mode_rc.get(), trimmed_q);
            if detect_power_prefix(cur_mode, trimmed_q) != PowerPrefix::File {
                return;
            }
            *results_rc.borrow_mut() = hits.clone();
            let next_items: Vec<OmniItem> = hits.into_iter().map(OmniItem::File).collect();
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

    pub(super) fn spawn_process_prefix_scan(&self) {
        let this_gen = self.proc_refresh_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let gen_arc = Arc::clone(&self.proc_refresh_gen);
        let proc_rc = Rc::clone(&self.proc_results);
        let at_rc = Rc::clone(&self.proc_snapshot_at);
        let lb_weak = self.listbox.downgrade();
        let items_rc = Rc::clone(&self.items);
        let prev_weak = self.preview_box.downgrade();
        let loc_rc = Rc::clone(&self.locale);
        let tex_rc = Rc::clone(&self.tex_cache);
        let icons_rc = Rc::clone(&self.app_icon_cache);
        let entry_weak = self.search_entry.downgrade();
        let mode_rc = Rc::clone(&self.mode);
        let rail_rc = Rc::clone(&self.current_rail_style);
        let armed_rc = Rc::clone(&self.sigkill_armed_pid);
        let ctx_base = self.preview_ctx_base.clone();
        let tx_c = self.ui_tx.clone();
        let apps_empty: Vec<DesktopAppEntry> = Vec::new();
        glib::spawn_future_local(async move {
            let snapshot =
                gio::spawn_blocking(|| list_user_processes("", MAX_PROC_SNAPSHOT_ITEMS))
                    .await
                    .unwrap_or_default();
            if gen_arc.load(Ordering::Relaxed) != this_gen {
                return;
            }
            let (Some(lb_rc), Some(prev_rc), Some(entry_rc)) =
                (lb_weak.upgrade(), prev_weak.upgrade(), entry_weak.upgrade())
            else {
                return;
            };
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
