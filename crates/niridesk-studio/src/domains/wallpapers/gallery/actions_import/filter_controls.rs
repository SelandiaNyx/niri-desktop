//! Workshop age-rating toggles, clear-filters button, pagination, source/type dropdown,
//! favorites toggle, and debounced search wiring for `"wallpapers-gallery"`.
//!
//! - **Owns**: binding filter/search/pagination signals to `GalleryUi` state and triggering
//!   gallery rebuilds plus persisted rating-filter saves.
//! - **Does NOT own**: file dialogs, local folder import, or deduplication (`import_local.rs`,
//!   `folder_and_dedupe.rs`).
//! - **Lifecycle safety**: avoids self-owning button clones by using signal closure parameters
//!   and downgrades cross-widget references (`type_dd`, `fav_filter_btn`, `fav_filter_icon`,
//!   `search_entry`, rating pill buttons) to `glib::WeakRef` so GTK closures never form cycles.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;

use super::super::super::WallpaperDomainShared;
use super::super::card_shell::GalleryUi;
use super::super::grid_inspector::GridHandles;
use super::super::tile_widget::FilterChip;
use crate::domains::set_pill_active;
use crate::runtime::StudioRuntime;

const DEFAULT_VISIBLE_LIMIT: usize = 72;
const SEARCH_DEBOUNCE_MS: u64 = 180;

/// Take and remove a pending `glib::SourceId`, dropping the `RefMut` borrow before `remove()`.
fn clear_source_id(slot: &RefCell<Option<glib::SourceId>>) {
    let pending = slot.try_borrow_mut().ok().and_then(|mut t| t.take());
    if let Some(src) = pending {
        src.remove();
    }
}

pub(super) fn wire_filter_controls(
    ui: &GalleryUi,
    grid: &GridHandles,
    runtime: &StudioRuntime,
    shared: &WallpaperDomainShared,
    _loc: UiLocale,
) {
    let active_chip = ui.active_chip.clone();
    let favorites_only_filter = ui.favorites_only_filter.clone();
    let visible_limit = ui.visible_limit.clone();
    let suppress_type_dd = ui.suppress_type_dd.clone();
    let rebuild_gallery = Rc::clone(&grid.rebuild_gallery);

    let rating_save_seq = Arc::new(AtomicU64::new(0));
    let persist_rating_filter: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        let seq_ref = Arc::clone(&rating_save_seq);
        Rc::new(move || {
            limit_ref.set(DEFAULT_VISIBLE_LIMIT);
            reb();
            if rt.read_only_mode {
                return;
            }
            let rf = sh.wp_state.borrow().rating_filter.clone();
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let seq = seq_ref.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
            let seq_bg = Arc::clone(&seq_ref);
            rt.tokio_rt.spawn(async move {
                let mut g = ctrl.lock_owned().await;
                if seq_bg.load(Ordering::Acquire) != seq {
                    return;
                }
                if let Err(err) = tokio::task::spawn_blocking(move || {
                    g.state_mut().rating_filter = rf;
                    g.save_state()
                })
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))
                .and_then(|r| r.map_err(|e| std::io::Error::other(e.to_string())))
                {
                    tracing::warn!(%err, "failed saving wallpaper rating filter");
                }
            });
        })
    };

    // Wire Workshop age-rating filter toggles using closure parameter `btn` (no self-cycle).
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save_rf = Rc::clone(&persist_rating_filter);
        ui.rf_everyone_btn.connect_clicked(move |btn| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.everyone = !g.rating_filter.everyone;
                g.rating_filter.everyone
            };
            set_pill_active(btn, next);
            save_rf();
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save_rf = Rc::clone(&persist_rating_filter);
        ui.rf_question_btn.connect_clicked(move |btn| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.questionable = !g.rating_filter.questionable;
                g.rating_filter.questionable
            };
            set_pill_active(btn, next);
            save_rf();
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save_rf = Rc::clone(&persist_rating_filter);
        ui.rf_mature_btn.connect_clicked(move |btn| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.mature = !g.rating_filter.mature;
                g.rating_filter.mature
            };
            set_pill_active(btn, next);
            save_rf();
        });
    }

    // Wire `Clear Filters` button with weak cross-widget handles.
    {
        let chip_ref = Rc::clone(&active_chip);
        let fav_only_ref = Rc::clone(&favorites_only_filter);
        let limit_ref = Rc::clone(&visible_limit);
        let type_dd_w = ui.type_dd.downgrade();
        let sup_dd = Rc::clone(&suppress_type_dd);
        let fav_filter_w = ui.fav_filter_btn.downgrade();
        let st_ref = Rc::clone(&shared.wp_state);
        let search_w = ui.search_entry.downgrade();
        let rf_e_w = ui.rf_everyone_btn.downgrade();
        let rf_q_w = ui.rf_question_btn.downgrade();
        let rf_m_w = ui.rf_mature_btn.downgrade();
        let save_rf = Rc::clone(&persist_rating_filter);
        ui.clear_filters_btn.connect_clicked(move |_| {
            chip_ref.set(FilterChip::All);
            fav_only_ref.set(false);
            limit_ref.set(DEFAULT_VISIBLE_LIMIT);
            if let Some(type_dd) = type_dd_w.upgrade() {
                sup_dd.set(true);
                type_dd.set_selected(0);
                sup_dd.set(false);
            }
            if let Some(fav_filter_btn) = fav_filter_w.upgrade()
                && fav_filter_btn.is_active()
            {
                fav_filter_btn.set_active(false);
            }
            {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.everyone = true;
                g.rating_filter.questionable = true;
                g.rating_filter.mature = true;
            }
            for btn_w in [&rf_e_w, &rf_q_w, &rf_m_w] {
                if let Some(btn) = btn_w.upgrade() {
                    set_pill_active(&btn, true);
                }
            }
            if let Some(search_entry) = search_w.upgrade() {
                search_entry.set_text("");
            }
            save_rf();
        });
    }

    // Wire Load More pagination button (disconnect on card destroy to break `rebuild_gallery` cycle).
    let load_more_sig = {
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        ui.load_more_btn.connect_clicked(move |_| {
            limit_ref.set(limit_ref.get().saturating_add(DEFAULT_VISIBLE_LIMIT));
            reb();
        })
    };

    // Wire type/source DropDown, Favorites toggle, & debounced search.
    {
        let chip_ref = Rc::clone(&active_chip);
        let limit_ref = Rc::clone(&visible_limit);
        let sup_dd = Rc::clone(&suppress_type_dd);
        let reb = Rc::clone(&rebuild_gallery);
        ui.type_dd.connect_selected_notify(move |dd| {
            if sup_dd.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let target = FilterChip::DROPDOWN
                .get(idx)
                .copied()
                .unwrap_or(FilterChip::All);
            chip_ref.set(target);
            limit_ref.set(DEFAULT_VISIBLE_LIMIT);
            reb();
        });
    }
    {
        let fav_only_ref = Rc::clone(&favorites_only_filter);
        let limit_ref = Rc::clone(&visible_limit);
        let icon_w = ui.fav_filter_icon.downgrade();
        let reb = Rc::clone(&rebuild_gallery);
        ui.fav_filter_btn.connect_toggled(move |tb| {
            let active = tb.is_active();
            fav_only_ref.set(active);
            if let Some(icon) = icon_w.upgrade() {
                icon.set_icon_name(Some(if active {
                    "starred-symbolic"
                } else {
                    "non-starred-symbolic"
                }));
            }
            limit_ref.set(DEFAULT_VISIBLE_LIMIT);
            reb();
        });
    }
    let search_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let search_sig = {
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        let search_w = ui.search_entry.downgrade();
        let search_seq = Rc::new(Cell::new(0_u64));
        let timer_slot = Rc::clone(&search_timer);
        ui.search_entry.connect_search_changed(move |_| {
            limit_ref.set(DEFAULT_VISIBLE_LIMIT);
            clear_source_id(&timer_slot);
            let seq = search_seq.get().wrapping_add(1);
            search_seq.set(seq);
            let seq_check = Rc::clone(&search_seq);
            let reb_c = Rc::clone(&reb);
            let search_check = search_w.clone();
            let timer_done = Rc::clone(&timer_slot);
            let src =
                glib::timeout_add_local_once(Duration::from_millis(SEARCH_DEBOUNCE_MS), move || {
                    if let Ok(mut t) = timer_done.try_borrow_mut() {
                        *t = None;
                    }
                    if seq_check.get() == seq && search_check.upgrade().is_some() {
                        reb_c();
                    }
                });
            if let Ok(mut t) = timer_slot.try_borrow_mut() {
                *t = Some(src);
            }
        })
    };

    // Cancel pending search debounce on unmap, and tear down timer + cyclic signal handlers on destroy.
    {
        let timer_unmap = Rc::clone(&search_timer);
        ui.search_entry.connect_unmap(move |_| {
            clear_source_id(&timer_unmap);
        });
    }
    {
        let timer_destroy = Rc::clone(&search_timer);
        let load_more_w = ui.load_more_btn.downgrade();
        let search_w = ui.search_entry.downgrade();
        let load_more_sig_opt = Rc::new(RefCell::new(Some(load_more_sig)));
        let search_sig_opt = Rc::new(RefCell::new(Some(search_sig)));
        ui.card.connect_destroy(move |_| {
            clear_source_id(&timer_destroy);
            let load_more_id = load_more_sig_opt
                .try_borrow_mut()
                .ok()
                .and_then(|mut sig| sig.take());
            if let Some(id) = load_more_id
                && let Some(btn) = load_more_w.upgrade()
            {
                btn.disconnect(id);
            }
            let search_id = search_sig_opt
                .try_borrow_mut()
                .ok()
                .and_then(|mut sig| sig.take());
            if let Some(id) = search_id
                && let Some(entry) = search_w.upgrade()
            {
                entry.disconnect(id);
            }
        });
    }
}
