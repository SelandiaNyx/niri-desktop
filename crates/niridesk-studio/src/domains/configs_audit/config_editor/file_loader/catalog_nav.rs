//! Cycle-free `WeakNavWidgets`, category/search filtering, hooks registration, and dirty-discard
//! navigation handlers for `configs_audit::config_editor::file_loader`.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, ConfigCategory};

use super::super::super::ConfigsAuditHooks;
use super::super::editor_ui::EditorUi;
use super::super::helpers::{confirm_discard_unsaved, format_count_badge};
use crate::domains::{DomainCoordinator, score_search_match, set_pill_active};
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct WeakNavWidgets {
    pub(super) file_dd: glib::WeakRef<gtk4::DropDown>,
    pub(super) config_search: glib::WeakRef<gtk4::SearchEntry>,
    pub(super) file_str_list: glib::WeakRef<gtk4::StringList>,
    pub(super) match_count_badge: glib::WeakRef<gtk4::Label>,
    pub(super) cat_btns: Rc<Vec<(ConfigCategory, glib::WeakRef<gtk4::Button>)>>,
}

pub(super) fn build_set_nav_controls_sensitive(nav: &WeakNavWidgets) -> Rc<dyn Fn(bool)> {
    let dd_n = nav.file_dd.clone();
    let search_n = nav.config_search.clone();
    let cats_n = Rc::clone(&nav.cat_btns);
    Rc::new(move |sens: bool| {
        if let Some(dd) = dd_n.upgrade() {
            dd.set_sensitive(sens);
        }
        if let Some(se) = search_n.upgrade() {
            se.set_sensitive(sens);
        }
        for (_, bw) in cats_n.iter() {
            if let Some(b) = bw.upgrade() {
                b.set_sensitive(sens);
            }
        }
    })
}

pub(super) fn wire_catalog_nav(
    ui: &EditorUi,
    nav: &WeakNavWidgets,
    load_selected_entry: &Rc<dyn Fn(usize)>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) {
    {
        let reload_fn = Rc::clone(load_selected_entry);
        let idx_ref = Rc::clone(&ui.current_file_idx);
        let busy_hook = Rc::clone(&ui.mutation_busy);
        *hooks.reload_active_editor.borrow_mut() = Some(Rc::new(move || {
            if busy_hook.get() {
                return;
            }
            let idx = idx_ref.get();
            if idx != gtk4::INVALID_LIST_POSITION {
                reload_fn(idx as usize);
            }
        }));
    }

    // Returns `true` when `load_fn` was already invoked so `refresh_editor_catalog` avoids a duplicate reload.
    type PopulateEntriesFn = Rc<dyn Fn(ConfigCategory, &str) -> bool>;
    let populate_entries_fn: PopulateEntriesFn = {
        let mgr = Arc::clone(&runtime.config_mgr);
        let list_model_w = nav.file_str_list.clone();
        let dd_w = nav.file_dd.clone();
        let entries_ref = Rc::clone(&ui.visible_entries);
        let sup = Rc::clone(&ui.suppress_dd);
        let load_fn = Rc::clone(load_selected_entry);
        let count_b_w = nav.match_count_badge.clone();
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let cur_spec_ref = Rc::clone(&ui.current_spec_id);
        let cur_idx_ref = Rc::clone(&ui.current_file_idx);

        Rc::new(move |cat: ConfigCategory, query: &str| {
            let (Some(list_model), Some(dd_w), Some(count_b)) = (
                list_model_w.upgrade(),
                dd_w.upgrade(),
                count_b_w.upgrade(),
            ) else {
                return false;
            };
            sup.set(true);
            let old_len = list_model.n_items();
            let q_trimmed = query.trim();
            let all = mgr.catalog();
            let matching: Vec<ConfigCatalogEntry> = if q_trimmed.is_empty() {
                all.into_iter().filter(|e| e.category == cat).collect()
            } else {
                let mut scored: Vec<(u32, usize, ConfigCatalogEntry)> = all
                    .into_iter()
                    .enumerate()
                    .filter_map(|(ord, entry)| {
                        let p_str = entry.path.display().to_string();
                        score_search_match(
                            q_trimmed,
                            &[
                                entry.title(loc.is_zh()),
                                entry.title(!loc.is_zh()),
                                &entry.id,
                                &p_str,
                            ],
                            &[
                                entry.description(loc.is_zh()),
                                entry.description(!loc.is_zh()),
                            ],
                        )
                        .map(|score| (score, ord, entry))
                    })
                    .collect();
                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                scored.into_iter().map(|(_, _, e)| e).collect()
            };

            let titles: Vec<&str> = matching.iter().map(|e| e.title(loc.is_zh())).collect();
            count_b.set_text(&format_count_badge(matching.len(), loc));
            list_model.splice(0, old_len, &titles);

            let prev_id = cur_spec_ref.borrow().clone();
            let preserved_pos = prev_id
                .as_deref()
                .and_then(|id| matching.iter().position(|e| e.id == id));

            *entries_ref.borrow_mut() = matching;

            if let Some(pos) = preserved_pos {
                cur_idx_ref.set(pos as u32);
                dd_w.set_selected(pos as u32);
                sup.set(false);
                false
            } else if dirty_ref.get() {
                cur_idx_ref.set(gtk4::INVALID_LIST_POSITION);
                dd_w.set_selected(gtk4::INVALID_LIST_POSITION);
                sup.set(false);
                false
            } else {
                dd_w.set_selected(0);
                sup.set(false);
                load_fn(0);
                true
            }
        })
    };

    {
        let pop_hook = Rc::clone(&populate_entries_fn);
        let cat_hook = Rc::clone(&ui.active_cat);
        let search_hook = nav.config_search.clone();
        let reload_hook = Rc::clone(load_selected_entry);
        let idx_hook = Rc::clone(&ui.current_file_idx);
        let dirty_hook = Rc::clone(&coord.editor_dirty);
        let busy_hook = Rc::clone(&ui.mutation_busy);
        *hooks.refresh_editor_catalog.borrow_mut() = Some(Rc::new(move || {
            if busy_hook.get() {
                return;
            }
            let Some(se) = search_hook.upgrade() else {
                return;
            };
            let loaded = pop_hook(cat_hook.get(), &se.text());
            let idx = idx_hook.get();
            if !loaded && !dirty_hook.get() && idx != gtk4::INVALID_LIST_POSITION {
                reload_hook(idx as usize);
            }
        }));
    }

    populate_entries_fn(ConfigCategory::NiriModules, "");

    {
        let pop_s = Rc::clone(&populate_entries_fn);
        let active_c = Rc::clone(&ui.active_cat);
        let busy_s = Rc::clone(&ui.mutation_busy);
        ui.config_search.connect_search_changed(move |se| {
            if busy_s.get() {
                return;
            }
            pop_s(active_c.get(), &se.text());
        });
    }

    {
        let sup = Rc::clone(&ui.suppress_dd);
        let load_fn = Rc::clone(load_selected_entry);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let cur_idx_ref = Rc::clone(&ui.current_file_idx);
        let busy_dd = Rc::clone(&ui.mutation_busy);
        ui.file_dd.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            if busy_dd.get() {
                sup.set(true);
                dd.set_selected(cur_idx_ref.get());
                sup.set(false);
                return;
            }
            let raw_next = dd.selected();
            if raw_next == gtk4::INVALID_LIST_POSITION {
                return;
            }
            let next_idx = raw_next as usize;
            let prev_idx = cur_idx_ref.get();
            if raw_next == prev_idx {
                return;
            }
            if !dirty_flag.get() {
                load_fn(next_idx);
                return;
            }
            let load_ok = Rc::clone(&load_fn);
            let dirty_ok = Rc::clone(&dirty_flag);
            let dd_cancel_w = dd.downgrade();
            let sup_cancel = Rc::clone(&sup);
            confirm_discard_unsaved(
                dd.upcast_ref::<gtk4::Widget>(),
                loc,
                move || {
                    dirty_ok.set(false);
                    load_ok(next_idx);
                },
                move || {
                    if let Some(dd_cancel) = dd_cancel_w.upgrade() {
                        sup_cancel.set(true);
                        dd_cancel.set_selected(prev_idx);
                        sup_cancel.set(false);
                    }
                },
            );
        });
    }

    for (cat_val, btn) in ui.cat_btns_rc.iter() {
        let target_cat = *cat_val;
        let active_c = Rc::clone(&ui.active_cat);
        let all_b = Rc::clone(&nav.cat_btns);
        let pop_c = Rc::clone(&populate_entries_fn);
        let search_w = nav.config_search.clone();
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let busy_c = Rc::clone(&ui.mutation_busy);
        btn.connect_clicked(move |b| {
            if busy_c.get() {
                return;
            }
            let Some(search_c) = search_w.upgrade() else {
                return;
            };
            let had_search = !search_c.text().trim().is_empty();
            if active_c.get() == target_cat && !had_search {
                return;
            }
            let apply_cat = {
                let active_c2 = Rc::clone(&active_c);
                let all_b2 = Rc::clone(&all_b);
                let pop_c2 = Rc::clone(&pop_c);
                let search_w2 = search_w.clone();
                let busy_c2 = Rc::clone(&busy_c);
                move || {
                    if busy_c2.get() {
                        return;
                    }
                    active_c2.set(target_cat);
                    for (c, btn_w) in all_b2.iter() {
                        if let Some(btn_item) = btn_w.upgrade() {
                            set_pill_active(&btn_item, *c == target_cat);
                        }
                    }
                    if let Some(se) = search_w2.upgrade() {
                        if !se.text().is_empty() {
                            se.set_text("");
                        } else {
                            pop_c2(target_cat, "");
                        }
                    }
                }
            };
            if !dirty_flag.get() {
                apply_cat();
                return;
            }
            let dirty_ok = Rc::clone(&dirty_flag);
            confirm_discard_unsaved(
                b.upcast_ref::<gtk4::Widget>(),
                loc,
                move || {
                    dirty_ok.set(false);
                    apply_cat();
                },
                || {},
            );
        });
    }
}
