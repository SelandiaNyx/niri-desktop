//! Render/refresh closures, visibility-aware 2s live auto-refresh timer, and destroy cleanup
//! for `task_manager::card_shell`.
//!
//! - **Owns**: Building `render_procs` and `refresh_procs` closures, guarding async refresh
//!   completions with monotonic tickets and coordinator generation checks, managing the 2s live
//!   polling timer, and tearing down all `SourceId`s and callback slots on destroy/unmap.
//! - **Does NOT own**: Toolbar widget construction or pill signal wiring (`controls.rs`).
//! - **Safety**: Only weak widget references and weak callback-slot references cross async or
//!   timer boundaries; backend errors are Bidi/control-sanitized before label/toast rendering.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::CpuTopologyInfo;

use super::super::process_rows::populate_process_rows;
use super::super::{ProcViewMode, ProcessRowContext, ProcessViewOptions};
use super::sanitize::{begin_refresh_ticket, format_refresh_error, should_apply_refresh_result};
use super::state::{TaskCardState, WeakCardWidgets, clear_source_id, invoke_weak_slot};
use crate::domains::{DomainCoordinator, clear_box_children};
use crate::runtime::StudioRuntime;

/// Named callback pair returned by [`build_render_and_refresh`] to prevent accidental swapping.
pub(super) struct CardCallbacks {
    pub(super) render: Rc<dyn Fn()>,
    pub(super) refresh: Rc<dyn Fn()>,
}

/// Build the `render_procs` and `refresh_procs` callbacks backed solely by weak widget handles.
pub(super) fn build_render_and_refresh(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    cpu_topo_rc: &Rc<CpuTopologyInfo>,
    state: &TaskCardState,
    weak_widgets: &WeakCardWidgets,
    loc: UiLocale,
) -> CardCallbacks {
    let render_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let session = Rc::clone(&state.session);
        let topo_ref = Rc::clone(cpu_topo_rc);
        let sort_c = Rc::clone(&state.sort);
        let scope_c = Rc::clone(&state.scope);
        let view_c = Rc::clone(&state.view_mode);
        let pages = Rc::clone(&state.pages);
        let expanded_c = Rc::clone(&state.expanded_groups);
        let widgets = weak_widgets.clone();
        let slot_r = state.refresh_procs_weak.clone();
        let render_slot_r = state.render_procs_weak.clone();
        let pop_cnt_r = Rc::clone(&state.active_popovers);
        let pend_r = Rc::clone(&state.pending_live_render);
        let flight = Rc::clone(&state.refresh_in_flight);
        let search = Rc::clone(&state.search_idle);

        Rc::new(move || {
            // Sort, scope, manual refresh and the worker all render the
            // latest entry text. One such render supersedes pending input.
            clear_source_id(&search);
            let (Some(search_w), Some(list_w), Some(count_w), Some(pager_w), Some(st_lbl)) = (
                widgets.search.upgrade(),
                widgets.list_box.upgrade(),
                widgets.count_lbl.upgrade(),
                widgets.pager.upgrade(),
                widgets.status_lbl.upgrade(),
            ) else {
                return;
            };
            let procs_snap = Rc::clone(&session.snapshot.borrow());
            // An explicit filter or page change has already taken the
            // newest snapshot, so it supersedes a queued idle redraw.
            pend_r.set(false);
            if procs_snap.entries.is_empty() {
                clear_box_children(&list_w);
                pages.reset();
                clear_box_children(&pager_w);
                pager_w.set_visible(false);
                count_w.set_tooltip_text(None);
                count_w.set_text(if rt.read_only_mode || rt.gallery {
                    tr(
                        loc,
                        "预览中不读取进程。",
                        "Process sampling is disabled in preview.",
                    )
                } else if flight.get() {
                    tr(loc, "正在读取进程…", "Reading processes…")
                } else {
                    tr(
                        loc,
                        "暂无进程数据，可点击刷新重试。",
                        "No process data. Click Refresh to retry.",
                    )
                });
                return;
            }
            let q = search_w.text().trim().to_lowercase();
            let ctx = ProcessRowContext {
                rt: &rt,
                status_lbl: &st_lbl,
                coord: &coord_c,
                cpu_topo: &topo_ref,
                refresh_slot: &slot_r,
                render_slot: &render_slot_r,
                active_popovers: &pop_cnt_r,
                pending_render: &pend_r,
                locale: loc,
                self_pid: std::process::id() as i32,
                observations: &procs_snap.observations,
            };
            let opts = ProcessViewOptions {
                scope: scope_c.get(),
                sort: sort_c.get(),
                query: &q,
                pages: &pages,
            };
            match view_c.get() {
                ProcViewMode::GroupedTree => {
                    super::super::super::task_manager_tree::populate_grouped_process_tree(
                        &list_w,
                        &count_w,
                        &pager_w,
                        &procs_snap,
                        &opts,
                        &expanded_c,
                        &ctx,
                    );
                }
                ProcViewMode::FlatList => {
                    populate_process_rows(&list_w, &count_w, &pager_w, &procs_snap, &opts, &ctx);
                }
            }
        })
    };

    let refresh_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let session = Rc::clone(&state.session);
        let render_weak = state.render_procs_weak.clone();
        let readback = state.refresh_procs_weak.clone();
        let in_flight = Rc::clone(&state.refresh_in_flight);
        let refresh_gen = Rc::clone(&state.refresh_gen);
        let pop_cnt = Rc::clone(&state.active_popovers);
        let pend_render = Rc::clone(&state.pending_live_render);
        let btn_w = weak_widgets.refresh_btn.clone();
        let st_w = weak_widgets.status_lbl.clone();
        let expected_coord_gen = coord.generation();

        Rc::new(move || {
            if coord_c.generation() != expected_coord_gen
                || rt.read_only_mode
                || rt.gallery
                || !session.mapped.get()
                || *coord_c.active_tab.borrow() != StudioTab::PerformanceGaming
            {
                return;
            }
            let Some(req_gen) = begin_refresh_ticket(&in_flight, &refresh_gen) else {
                // The live timer already skips busy reads. A direct
                // request here can follow an action whose result an older
                // snapshot could not possibly have observed.
                session.request_readback();
                return;
            };
            if let Some(btn) = btn_w.upgrade() {
                btn.set_sensitive(false);
            }
            if session.snapshot.borrow().entries.is_empty() {
                invoke_weak_slot(&render_weak);
            }
            let request = session.start();
            let catalog = Arc::clone(&rt.applications.index.borrow());
            let session_done = Rc::clone(&session);
            let render_done = render_weak.clone();
            let readback = readback.clone();
            let flight_done = Rc::clone(&in_flight);
            let gen_done = Rc::clone(&refresh_gen);
            let pop_done = Rc::clone(&pop_cnt);
            let pend_done = Rc::clone(&pend_render);
            let btn_fin = btn_w.clone();
            let st_fin = st_w.clone();
            let coord_fin = coord_c.clone();

            coord_c.spawn_scoped(&rt, request.collect(catalog, loc), move |res| {
                if !should_apply_refresh_result(req_gen, gen_done.get())
                    || coord_fin.generation() != expected_coord_gen
                    || !session_done.mapped.get()
                {
                    return;
                }
                flight_done.set(false);
                if let Some(btn) = btn_fin.upgrade() {
                    btn.set_sensitive(true);
                }
                if session_done.take_readback() {
                    invoke_weak_slot(&readback);
                    return;
                }
                match res {
                    Ok(sample) => session_done.apply(sample),
                    Err(err) => {
                        let msg = format_refresh_error(loc, &err);
                        if let Some(st) = st_fin.upgrade() {
                            st.add_css_class("nd-user-content");
                            st.set_text(&msg);
                        }
                        coord_fin.toast(&msg);
                    }
                }
                // Errors may update the status, but must not replace the
                // row underneath a pending review either.
                pend_done.set(true);
                super::super::menu::flush(&pop_done, &pend_done, &render_done);
            });
        })
    };

    CardCallbacks {
        render: render_procs,
        refresh: refresh_procs,
    }
}

/// Wire the visibility-aware 2-second live auto-refresh timer and deterministic destroy/unmap
/// cleanup for both timers and callback slots.
pub(super) fn wire_live_timer_and_cleanup(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    proc_card: &gtk4::Box,
    sub_scroller: &gtk4::ScrolledWindow,
    btn_live_refresh: &gtk4::ToggleButton,
    widgets: &WeakCardWidgets,
    state: TaskCardState,
) {
    let expected_gen = coord.generation();
    let sync_live_timer: Rc<dyn Fn(&gtk4::ToggleButton)> = {
        let rt_s = runtime.clone();
        let coord_s = coord.clone();
        let sc_s = sub_scroller.downgrade();
        let tab_s = Rc::clone(&coord.active_tab);
        let slot_s = Rc::clone(&state.live_timer_source);
        let ref_s = state.refresh_procs_weak.clone();
        let pop_s = Rc::clone(&state.active_popovers);
        let flight_s = Rc::clone(&state.refresh_in_flight);

        Rc::new(move |btn: &gtk4::ToggleButton| {
            clear_source_id(&slot_s);
            if coord_s.generation() != expected_gen {
                return;
            }
            if !btn.is_active() || rt_s.read_only_mode || rt_s.gallery {
                if (rt_s.read_only_mode || rt_s.gallery) && btn.is_active() {
                    btn.set_active(false);
                }
                return;
            }
            let Some(sc_now) = sc_s.upgrade() else {
                return;
            };
            if !sc_now.is_mapped() || !sc_now.is_visible() {
                return;
            }
            if *tab_s.borrow() == StudioTab::PerformanceGaming && pop_s.get() == 0 {
                invoke_weak_slot(&ref_s);
            }

            let sc_cb = sc_s.clone();
            let btn_cb = btn.downgrade();
            let rt_cb = rt_s.clone();
            let coord_cb = coord_s.clone();
            let tab_cb = Rc::clone(&tab_s);
            let slot_cb = Rc::clone(&slot_s);
            let ref_cb = ref_s.clone();
            let pop_cb = Rc::clone(&pop_s);
            let flight_cb = Rc::clone(&flight_s);

            let source_id = glib::timeout_add_local(Duration::from_secs(2), move || {
                let Some(sc) = sc_cb.upgrade() else {
                    if let Ok(mut s) = slot_cb.try_borrow_mut() {
                        *s = None;
                    }
                    return glib::ControlFlow::Break;
                };
                let Some(toggle) = btn_cb.upgrade() else {
                    if let Ok(mut s) = slot_cb.try_borrow_mut() {
                        *s = None;
                    }
                    return glib::ControlFlow::Break;
                };
                if coord_cb.generation() != expected_gen
                    || !toggle.is_active()
                    || rt_cb.read_only_mode
                    || !sc.is_mapped()
                    || !sc.is_visible()
                    || ref_cb.upgrade().is_none()
                {
                    if let Ok(mut s) = slot_cb.try_borrow_mut() {
                        *s = None;
                    }
                    return glib::ControlFlow::Break;
                }
                if *tab_cb.borrow() != StudioTab::PerformanceGaming
                    || pop_cb.get() > 0
                    || flight_cb.get()
                {
                    return glib::ControlFlow::Continue;
                }
                invoke_weak_slot(&ref_cb);
                glib::ControlFlow::Continue
            });
            if let Ok(mut s) = slot_s.try_borrow_mut() {
                *s = Some(source_id);
            } else {
                source_id.remove();
            }
        })
    };

    {
        let sync_toggle = Rc::clone(&sync_live_timer);
        btn_live_refresh.connect_toggled(move |btn| sync_toggle(btn));
    }
    {
        let sync_map = sync_live_timer;
        let btn_map = btn_live_refresh.downgrade();
        let session = Rc::clone(&state.session);
        let first = state.refresh_procs_weak.clone();
        let enabled = !runtime.read_only_mode && !runtime.gallery;
        sub_scroller.connect_map(move |_| {
            if !enabled {
                return;
            }
            session.mapped.set(true);
            if let Some(btn) = btn_map.upgrade()
                && btn.is_active()
            {
                sync_map(&btn);
            } else {
                // One fresh snapshot per visit. The optional repeating timer
                // remains off unless the user explicitly enables it.
                invoke_weak_slot(&first);
            }
        });
    }
    {
        let timer_unmap = Rc::clone(&state.live_timer_source);
        let session = Rc::clone(&state.session);
        let generation = Rc::clone(&state.refresh_gen);
        let flight = Rc::clone(&state.refresh_in_flight);
        let pending = Rc::clone(&state.pending_live_render);
        let expanded = Rc::clone(&state.expanded_groups);
        let render = state.render_procs_weak.clone();
        let refresh_btn = widgets.refresh_btn.clone();
        let search = widgets.search.clone();
        let status = widgets.status_lbl.clone();
        let note = status.upgrade().map(|label| label.text());
        sub_scroller.connect_unmap(move |_| {
            clear_source_id(&timer_unmap);
            if !session.mapped.get() {
                return;
            }
            // Revoke access first. Dropping old popovers can itself schedule
            // a refresh, which must not revive sampling while hidden.
            session.hide();
            generation.set(generation.get().wrapping_add(1));
            flight.set(false);
            pending.set(false);
            expanded.borrow_mut().clear();
            if let Some(btn) = refresh_btn.upgrade() {
                btn.set_sensitive(true);
            }
            if let Some(entry) = search.upgrade() {
                entry.set_text("");
            }
            if let (Some(label), Some(note)) = (status.upgrade(), note.as_ref()) {
                label.set_text(note);
            }
            invoke_weak_slot(&render);
        });
    }
    {
        let refresh_clear = state.refresh_procs_slot;
        let render_clear = state.render_procs_slot;
        let search_idle_clear = state.search_idle;
        let live_timer_clear = Rc::clone(&state.live_timer_source);
        let gen_clear = state.refresh_gen;
        let session = state.session;
        proc_card.connect_destroy(move |_| {
            session.hide();
            gen_clear.set(gen_clear.get().wrapping_add(1));
            if let Ok(mut s) = refresh_clear.try_borrow_mut() {
                *s = None;
            }
            if let Ok(mut s) = render_clear.try_borrow_mut() {
                *s = None;
            }
            clear_source_id(&search_idle_clear);
            clear_source_id(&live_timer_clear);
        });
    }
    {
        let timer_destroy = state.live_timer_source;
        sub_scroller.connect_destroy(move |_| {
            clear_source_id(&timer_destroy);
        });
    }
}
