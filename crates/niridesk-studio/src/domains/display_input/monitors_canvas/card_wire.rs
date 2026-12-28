//! Signal, gesture, off-thread KDL hydration, and Apply-button wiring for `monitors_canvas`.
//!
//! - **Owns**: `wire_monitors_canvas_controls`.
//! - **Does NOT own**: Widget tree construction (`card_ui.rs`), Cairo drawing (`canvas_draw.rs`),
//!   or the 10-second auto-revert dialog (`apply_revert.rs`).
//! - **Lifecycle invariant**: Breaks `SegmentedControl` self-reference slots on `connect_destroy`
//!   and guards dropdown/switch callbacks with `suppress_monitor_ui` to prevent re-entrancy loops.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriOutput, NiriOutputMode};

use super::apply_revert::{dispatch_niri_output_configs, show_10s_auto_revert_dialog};
use super::canvas_draw::snap_drag_coordinate;
use super::card_ui::CanvasControls;
use super::model::{
    EditableMonitor, SCALE_PRESETS, TRANSFORM_SLUGS, format_selector_hint, monitors_differ,
    parse_display_kdl_vrr_on_demand, populate_mode_string_list,
};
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
        apply_display_btn,
        out_dropdown,
        mode_model,
        mode_dropdown,
        tf_dropdown,
        scale_seg,
        scale_seg_slot,
        scale_refresh_slot,
        vrr_switch,
        vrr_ondemand_btn,
        id_seg,
        id_seg_slot,
        id_refresh_slot,
        id_subtitle_lbl,
        id_selector_lbl,
        display_status_lbl,
    } = c;

    let baseline_monitors: Rc<RefCell<Vec<EditableMonitor>>> =
        Rc::new(RefCell::new(monitors.borrow().clone()));

    let refresh_canvas_readouts: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let mons = Rc::clone(&monitors);
        let base_r = Rc::clone(&baseline_monitors);
        let sel = Rc::clone(&selected_idx);
        let canvas_w = canvas.downgrade();
        let hero_badge_w = hero_badge.downgrade();
        let status_lbl_w = display_status_lbl.downgrade();
        let scale_seg_r = Rc::clone(&scale_seg_slot);
        let id_seg_r = Rc::clone(&id_seg_slot);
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
                let peers: Vec<&NiriOutput> = guard.iter().map(|mon| &mon.raw).collect();
                let (lw, lh) = m.logical_size();
                let raw_hz = m.active_mode().map_or(60.0, NiriOutputMode::refresh_hz);
                let hz = if raw_hz.is_finite() && raw_hz > 0.0 { raw_hz } else { 60.0 };
                let sc = if m.scale.is_finite() { m.scale.clamp(0.5, 4.0) } else { 1.0 };
                let hero_txt = format!("{} · {hz:.0}Hz · {sc:.2}x ({lw}x{lh})", m.display_name());
                let vrr_txt = if !m.vrr_enabled {
                    tr(loc, "已关闭", "Off")
                } else if m.vrr_on_demand {
                    tr(loc, "按需激活", "On-Demand")
                } else {
                    tr(loc, "始终开启", "Always On")
                };
                let status_txt = match loc {
                    UiLocale::ZhCn => format!("输出 {} · 坐标 ({}, {}) · 逻辑分辨率 {lw}x{lh} · VRR：{vrr_txt}", m.display_name(), m.pos_x, m.pos_y),
                    UiLocale::EnUs => format!("Output {} · Position ({}, {}) · Logical {lw}x{lh} · VRR: {vrr_txt}", m.display_name(), m.pos_x, m.pos_y),
                };
                let (raw_selector, reason) = format_selector_hint(loc, m, &peers);
                let scale_idx = SCALE_PRESETS.iter().position(|&p| (p - sc).abs() < 0.02);
                let dirty = monitors_differ(&guard, &base_r.borrow());
                (hero_txt, status_txt, raw_selector, reason, m.identity_mode, scale_idx, dirty)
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
            if let Some(seg) = id_seg_r.borrow().as_ref() {
                seg.set_active(id_mode);
            }
            if let Some(idx) = scale_idx
                && let Some(seg) = scale_seg_r.borrow().as_ref()
            {
                seg.set_active(idx);
            }
            if let Some(apply_btn) = apply_btn_w.upgrade() {
                apply_btn.set_sensitive(!rt_r.read_only_mode && !active_rev_r.get() && dirty);
            }
            if let Some(canvas_ref) = canvas_w.upgrade() {
                canvas_ref.queue_draw();
            }
        })
    };
    *scale_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_canvas_readouts));
    *id_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_canvas_readouts));
    {
        let seg_clear = Rc::clone(&scale_seg_slot);
        let ref_clear = Rc::clone(&scale_refresh_slot);
        scale_seg.container.connect_destroy(move |_| {
            seg_clear.borrow_mut().take();
            ref_clear.borrow_mut().take();
        });
    }
    {
        let seg_clear = Rc::clone(&id_seg_slot);
        let ref_clear = Rc::clone(&id_refresh_slot);
        id_seg.container.connect_destroy(move |_| {
            seg_clear.borrow_mut().take();
            ref_clear.borrow_mut().take();
        });
    }

    // Drag gesture on canvas
    {
        let drag = gtk4::GestureDrag::new();
        let start_pos: Rc<Cell<(i32, i32)>> = Rc::new(Cell::new((0, 0)));
        let mons_b = Rc::clone(&monitors);
        let sel_b = Rc::clone(&selected_idx);
        let xform_b = Rc::clone(&canvas_transform_state);
        let start_b = Rc::clone(&start_pos);
        let out_dd_w = out_dropdown.downgrade();
        let refresh_b = Rc::clone(&refresh_canvas_readouts);

        drag.connect_drag_begin(move |_, x, y| {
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
                    start_b.set((m.pos_x, m.pos_y));
                    drop(guard);
                    if let Some(out_dd) = out_dd_w.upgrade() {
                        out_dd.set_selected(i as u32);
                    }
                    refresh_b();
                    return;
                }
            }
            if let Some(m) = guard.get(sel_b.get()) {
                start_b.set((m.pos_x, m.pos_y));
            }
        });

        let mons_u = Rc::clone(&monitors);
        let sel_u = Rc::clone(&selected_idx);
        let xform_u = Rc::clone(&canvas_transform_state);
        let start_u = Rc::clone(&start_pos);
        let refresh_u = Rc::clone(&refresh_canvas_readouts);

        drag.connect_drag_update(move |_, dx, dy| {
            let (scale_f, _, _) = *xform_u.borrow();
            if !scale_f.is_finite() || !dx.is_finite() || !dy.is_finite() || scale_f <= 0.0001 {
                return;
            }
            let (sx, sy) = start_u.get();
            let nx = snap_drag_coordinate(sx, dx, scale_f);
            let ny = snap_drag_coordinate(sy, dy, scale_f);
            if let Some(m) = mons_u.borrow_mut().get_mut(sel_u.get()) {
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

    {
        // Load `variable-refresh-rate on-demand=...` hints off the GTK main thread so cold
        // rendering never blocks on filesystem I/O.
        let kdl_path = runtime
            .niri_root_config
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("conf/display-settings.kdl");
        let mons_kdl = Rc::clone(&monitors);
        let base_kdl = Rc::clone(&baseline_monitors);
        let sync_kdl = Rc::clone(&sync_controls_from_selected);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    niridesk_sys::fs_safe::read_string_bounded_strict(&kdl_path, 512 * 1024, false)
                        .ok()
                        .map(|raw| parse_display_kdl_vrr_on_demand(&raw))
                        .unwrap_or_default()
                })
                .await
                .unwrap_or_default()
            },
            move |vrr_modes| {
                if vrr_modes.is_empty() {
                    return;
                }
                let is_dirty = monitors_differ(&base_kdl.borrow(), &mons_kdl.borrow());
                if is_dirty {
                    return;
                }
                for m in base_kdl.borrow_mut().iter_mut() {
                    if let Some(&on_demand) = vrr_modes.get(&m.raw.name) {
                        m.vrr_on_demand = on_demand;
                    }
                }
                for m in mons_kdl.borrow_mut().iter_mut() {
                    if let Some(&on_demand) = vrr_modes.get(&m.raw.name) {
                        m.vrr_on_demand = on_demand;
                    }
                }
                sync_kdl();
            },
        );
    }

    {
        let rt = runtime.clone();
        let mons = Rc::clone(&monitors);
        let baseline = Rc::clone(&baseline_monitors);
        let overlay = coord.overlay_host.clone();
        let coord_c = coord.clone();
        let status_lbl = display_status_lbl;
        let sync_ctrls = Rc::clone(&sync_controls_from_selected);
        let active_revert = Rc::clone(&coord.active_revert_dialog);
        let apply_btn_w = apply_display_btn.downgrade();

        apply_display_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                let msg = tr(loc, "只读预览模式：无法应用显示设置。", "Read-only preview mode.");
                status_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }
            if active_revert.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let proposed = mons.borrow().clone();
            let previous = baseline.borrow().clone();
            let rt_done = rt.clone();
            let overlay_done = overlay.clone();
            let mons_done = Rc::clone(&mons);
            let base_done = Rc::clone(&baseline);
            let status_done = status_lbl.clone();
            let sync_done = Rc::clone(&sync_ctrls);
            let active_done = Rc::clone(&active_revert);
            let apply_done_w = apply_btn_w.clone();
            let coord_done = coord_c.clone();
            let prop_arg = proposed.clone();

            let ro_bg = rt.read_only_mode;
            let niri_bg = rt.niri.clone();
            rt.spawn_on_main(
                async move { dispatch_niri_output_configs(ro_bg, niri_bg, prop_arg).await },
                move |res| match res {
                    Ok(()) => {
                        if let Some(apply_done) = apply_done_w.upgrade() {
                            show_10s_auto_revert_dialog(
                                &overlay_done,
                                &rt_done,
                                loc,
                                proposed,
                                previous,
                                mons_done,
                                base_done,
                                status_done,
                                sync_done,
                                active_done,
                                apply_done,
                            );
                        } else {
                            active_done.set(false);
                        }
                    }
                    Err(err) => {
                        active_done.set(false);
                        if let Some(apply_done) = apply_done_w.upgrade() {
                            apply_done.set_sensitive(monitors_differ(
                                &mons_done.borrow(),
                                &base_done.borrow(),
                            ));
                        }
                        let msg = match loc {
                            UiLocale::ZhCn => format!("应用显示设置失败：{err}"),
                            UiLocale::EnUs => format!("Failed to apply display settings: {err}"),
                        };
                        status_done.set_text(&msg);
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }
}
