//! Signal, gesture, off-thread KDL hydration, and Apply-button wiring for `monitors_canvas`.
//!
//! - **Owns**: `wire_monitors_canvas_controls`.
//! - **Does NOT own**: Widget tree construction (`card_ui.rs`), Cairo drawing (`canvas_draw.rs`),
//!   or the 10-second auto-revert dialog (`apply_revert.rs`).
//! - Widget handles in callbacks are weak. A shared signal suppression flag
//!   prevents programmatic selection changes from editing the new baseline.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriOutput, NiriOutputMode};

use super::card_ui::CanvasControls;
use super::geometry::{snap_drag_coordinate, snap_edges};
use super::model::{
    EditableMonitor, SCALE_PRESETS, TRANSFORM_SLUGS, format_selector_hint, monitors_differ,
    populate_mode_string_list,
};
use super::preview::Panel;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn wire_monitors_canvas_controls(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    c: CanvasControls,
    loc: UiLocale,
) {
    let CanvasControls {
        monitors,
        selected_idx,
        canvas,
        canvas_transform_state,
        body,
        undo_btn,
        refresh_btn,
        apply_display_btn,
        out_dropdown,
        mode_model,
        mode_dropdown,
        tf_dropdown,
        scale_seg,
        scale_refresh_slot,
        vrr_switch,
        vrr_ondemand_btn,
        id_seg,
        id_refresh_slot,
        id_subtitle_lbl,
        id_selector_lbl,
        display_status_lbl,
    } = c;

    let baseline_monitors: Rc<RefCell<Vec<EditableMonitor>>> =
        Rc::new(RefCell::new(monitors.borrow().clone()));

    let revision = Rc::new(Cell::new(None));
    let can_undo = Rc::new(Cell::new(false));
    let peers = Rc::new(RefCell::new(Vec::<NiriOutput>::new()));
    let refresh_canvas_readouts: Rc<dyn Fn()> = {
        let ready = Rc::clone(&revision);
        let undo_available = Rc::clone(&can_undo);
        let all_outputs = Rc::clone(&peers);
        let undo_w = undo_btn.downgrade();
        let mons = Rc::clone(&monitors);
        let base_r = Rc::clone(&baseline_monitors);
        let sel = Rc::clone(&selected_idx);
        let canvas_w = canvas.downgrade();
        let hero_badge_w = hero_badge.downgrade();
        let status_lbl_w = display_status_lbl.downgrade();
        let scale_seg_r = scale_seg.downgrade();
        let id_seg_r = id_seg.downgrade();
        let id_sub_w = id_subtitle_lbl.as_ref().map(ObjectExt::downgrade);
        let id_sel_w = id_selector_lbl.downgrade();
        let apply_btn_w = apply_display_btn.downgrade();
        let active_rev_r = Rc::clone(&coord.active_revert_dialog);

        Rc::new(move || {
            let (hero_txt, status_txt, raw_selector, reason, id_mode, scale_idx, dirty) = {
                let guard = mons.borrow();
                let Some(m) = guard.get(sel.get()) else {
                    return;
                };
                let all = all_outputs.borrow();
                let peers: Vec<&NiriOutput> = if all.is_empty() {
                    guard.iter().map(|mon| &mon.raw).collect()
                } else {
                    all.iter().collect()
                };
                let (lw, lh) = m.logical_size();
                let hz = m.active_mode().map_or(0.0, NiriOutputMode::refresh_hz);
                let sc = m.scale;
                let hero_txt = format!("{} · {hz}Hz · {sc:.2}x ({lw}x{lh})", m.display_name());
                let vrr_txt = if !m.vrr_enabled {
                    tr(loc, "已关闭", "Off")
                } else if m.vrr_on_demand {
                    tr(loc, "按需激活", "On-Demand")
                } else {
                    tr(loc, "始终开启", "Always On")
                };
                let status_txt = match loc {
                    UiLocale::ZhCn => format!(
                        "输出 {} · 坐标 ({}, {}) · 逻辑分辨率 {lw}x{lh} · VRR：{vrr_txt}",
                        m.display_name(),
                        m.pos_x,
                        m.pos_y
                    ),
                    UiLocale::EnUs => format!(
                        "Output {} · Position ({}, {}) · Logical {lw}x{lh} · VRR: {vrr_txt}",
                        m.display_name(),
                        m.pos_x,
                        m.pos_y
                    ),
                };
                let (raw_selector, reason) = format_selector_hint(loc, m, &peers);
                let scale_idx = SCALE_PRESETS.iter().position(|&p| (p - sc).abs() < 0.0001);
                let dirty = monitors_differ(&guard, &base_r.borrow());
                (
                    hero_txt,
                    status_txt,
                    raw_selector,
                    reason,
                    m.identity_mode,
                    scale_idx,
                    dirty,
                )
            };
            if let Some(hero_badge) = hero_badge_w.upgrade() {
                hero_badge.set_text(&hero_txt);
                hero_badge.set_tooltip_text(Some(&hero_txt));
            }
            if let Some(status_lbl) = status_lbl_w.upgrade() {
                status_lbl.add_css_class("nd-user-content");
                status_lbl.set_text(&status_txt);
            }
            if let Some(sub) = id_sub_w.as_ref().and_then(glib::WeakRef::upgrade) {
                sub.set_text(reason);
                sub.set_tooltip_text(Some(reason));
            }
            if let Some(id_sel) = id_sel_w.upgrade() {
                id_sel.set_text(&raw_selector);
                id_sel.set_tooltip_text(Some(&raw_selector));
            }
            id_seg_r.set_active(id_mode);
            if let Some(idx) = scale_idx {
                scale_seg_r.set_active(idx);
            } else {
                scale_seg_r.clear_active();
            }
            let enabled = ready.get().is_some() && !active_rev_r.get();
            if let Some(apply_btn) = apply_btn_w.upgrade() {
                apply_btn.set_sensitive(enabled && dirty);
            }
            if let Some(undo) = undo_w.upgrade() {
                undo.set_sensitive(enabled && undo_available.get() && !dirty);
            }
            if let Some(canvas_ref) = canvas_w.upgrade() {
                canvas_ref.queue_draw();
            }
        })
    };
    *scale_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_canvas_readouts));
    *id_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_canvas_readouts));

    // Drag gesture on canvas
    {
        let drag = gtk4::GestureDrag::new();
        let start_pos = Rc::new(Cell::new(None));
        let mons_b = Rc::clone(&monitors);
        let sel_b = Rc::clone(&selected_idx);
        let xform_b = Rc::clone(&canvas_transform_state);
        let start_b = Rc::clone(&start_pos);
        let out_dd_w = out_dropdown.downgrade();
        let refresh_b = Rc::clone(&refresh_canvas_readouts);

        drag.connect_drag_begin(move |_, x, y| {
            start_b.set(None);
            let (scale_f, ox, oy) = *xform_b.borrow();
            let guard = mons_b.borrow();
            for (i, m) in guard.iter().enumerate() {
                let (lw, lh) = m.logical_size();
                let rx = ox + f64::from(m.pos_x) * scale_f;
                let ry = oy + f64::from(m.pos_y) * scale_f;
                let rw = f64::from(lw) * scale_f;
                let rh = f64::from(lh) * scale_f;
                if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                    sel_b.set(i);
                    start_b.set(Some((i, m.pos_x, m.pos_y, scale_f)));
                    drop(guard);
                    if let Some(out_dd) = out_dd_w.upgrade() {
                        out_dd.set_selected(i as u32);
                    }
                    refresh_b();
                    return;
                }
            }
        });

        let mons_u = Rc::clone(&monitors);
        let sel_u = Rc::clone(&selected_idx);
        let start_u = Rc::clone(&start_pos);
        let refresh_u = Rc::clone(&refresh_canvas_readouts);

        drag.connect_drag_update(move |_, dx, dy| {
            let Some((idx, sx, sy, scale_f)) = start_u.get() else {
                return;
            };
            if !scale_f.is_finite() || !dx.is_finite() || !dy.is_finite() || scale_f <= 0.0001 {
                return;
            }
            if idx != sel_u.get() {
                return;
            };
            let nx = snap_drag_coordinate(sx, dx, scale_f);
            let ny = snap_drag_coordinate(sy, dy, scale_f);
            let (nx, ny) = snap_edges(&mons_u.borrow(), idx, (nx, ny), scale_f);
            if let Some(m) = mons_u.borrow_mut().get_mut(idx) {
                m.pos_x = nx;
                m.pos_y = ny;
            }
            refresh_u();
        });
        canvas.add_controller(drag);
    }

    // Wire monitor controls with re-entrancy & signal suppression guard
    let suppress_monitor_ui = Rc::new(Cell::new(false));
    let sync_controls_from_selected: Rc<dyn Fn()> = {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let sup = Rc::clone(&suppress_monitor_ui);
        let mode_model_w = mode_model.downgrade();
        let mode_dd_w = mode_dropdown.downgrade();
        let tf_dd_w = tf_dropdown.downgrade();
        let vrr_sw_w = vrr_switch.downgrade();
        let vrr_od_w = vrr_ondemand_btn.downgrade();
        let refresh_w = Rc::downgrade(&refresh_canvas_readouts);
        let ro_mode = runtime.read_only_mode;

        Rc::new(move || {
            let mon_opt = mons.borrow().get(sel.get()).cloned();
            let Some(m) = mon_opt else {
                return;
            };
            let tf_idx = TRANSFORM_SLUGS
                .iter()
                .position(|t| *t == m.transform)
                .unwrap_or(0);
            sup.set(true);
            if let Some(mm) = mode_model_w.upgrade() {
                populate_mode_string_list(&mm, &m);
            }
            if let Some(mode_dd) = mode_dd_w.upgrade() {
                mode_dd.set_selected(m.selected_mode_idx as u32);
                mode_dd.set_sensitive(!m.raw.is_custom_mode);
            }
            if let Some(tf_dd) = tf_dd_w.upgrade() {
                tf_dd.set_selected(tf_idx as u32);
            }
            if let Some(vrr_sw) = vrr_sw_w.upgrade() {
                vrr_sw.set_sensitive(!ro_mode && m.raw.vrr_supported);
                vrr_sw.set_active(m.raw.vrr_supported && m.vrr_enabled);
                vrr_sw.set_tooltip_text(Some(if m.raw.vrr_supported {
                    tr(
                        loc,
                        "启用或关闭显示器可变刷新率 (VRR)",
                        "Enable or disable Variable Refresh Rate (VRR)",
                    )
                } else {
                    tr(
                        loc,
                        "当前显示器未报告支持可变刷新率 (VRR)",
                        "This display does not report Variable Refresh Rate (VRR) support",
                    )
                }));
            }
            if let Some(vrr_od) = vrr_od_w.upgrade() {
                vrr_od.set_active(m.vrr_on_demand);
                vrr_od.set_sensitive(!ro_mode && m.raw.vrr_supported && m.vrr_enabled);
            }
            sup.set(false);
            if let Some(refresh) = refresh_w.upgrade() {
                refresh();
            }
        })
    };

    {
        let sel = Rc::clone(&selected_idx);
        let sync_ctrls = Rc::clone(&sync_controls_from_selected);
        let sup = Rc::clone(&suppress_monitor_ui);

        out_dropdown.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            sel.set(dd.selected() as usize);
            sync_ctrls();
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        mode_dropdown.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                let idx = dd.selected() as usize;
                if idx < m.raw.modes.len() {
                    m.selected_mode_idx = idx;
                }
            }
            refresh();
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        tf_dropdown.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            let idx = (dd.selected() as usize).min(TRANSFORM_SLUGS.len() - 1);
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.transform = TRANSFORM_SLUGS[idx].to_string();
            }
            refresh();
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        let od_btn_w = vrr_ondemand_btn.downgrade();
        let ro_mode = runtime.read_only_mode;
        vrr_switch.connect_state_set(move |_, active| {
            if sup.get() {
                return glib::Propagation::Proceed;
            }
            let supported = mons
                .borrow()
                .get(sel.get())
                .is_some_and(|m| m.raw.vrr_supported);
            if !supported {
                return glib::Propagation::Stop;
            }
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.vrr_enabled = active;
            }
            if let Some(od_btn) = od_btn_w.upgrade() {
                od_btn.set_sensitive(!ro_mode && active);
            }
            refresh();
            glib::Propagation::Proceed
        });
    }
    {
        let mons = Rc::clone(&monitors);
        let sel = Rc::clone(&selected_idx);
        let sup = Rc::clone(&suppress_monitor_ui);
        let refresh = Rc::clone(&refresh_canvas_readouts);
        vrr_ondemand_btn.connect_toggled(move |btn| {
            if sup.get() {
                return;
            }
            if let Some(m) = mons.borrow_mut().get_mut(sel.get()) {
                m.vrr_on_demand = btn.is_active();
            }
            refresh();
        });
    }

    sync_controls_from_selected();
    Panel {
        runtime: runtime.clone(),
        loc,
        monitors,
        selected_idx,
        revision,
        can_undo,
        peers,
        baseline: baseline_monitors,
        suppress: suppress_monitor_ui,
        sync: sync_controls_from_selected,
        active: coord.active_revert_dialog.clone(),
        host: coord.overlay_host.downgrade(),
        toasts: coord.toast_overlay.downgrade(),
        body: body.downgrade(),
        status: display_status_lbl.downgrade(),
        hero: hero_badge.downgrade(),
        selection: out_dropdown.downgrade(),
        apply: apply_display_btn.downgrade(),
        undo: undo_btn.downgrade(),
        refresh: refresh_btn.downgrade(),
        generation: coord.generation.clone(),
        built: coord.generation(),
        load_id: Cell::new(0),
    }
    .bind();
}
