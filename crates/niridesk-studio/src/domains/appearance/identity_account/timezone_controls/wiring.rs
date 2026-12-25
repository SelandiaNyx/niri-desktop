//! Signal wiring for OS system timezone and status-bar display timezone controls in
//! `appearance::identity_account::timezone_controls`.
//!
//! - **Owns**: `wire_system_timezone_controls` and `wire_bar_timezone_controls` (quick-pill
//!   clicks, searchable dropdown notifies, sync switch state changes, and async Polkit apply).
//! - **Does NOT own**: Widget construction (`selectors.rs`, `preview_grid.rs`) or timer
//!   management (`preview_grid.rs`).
//! - **Fault-isolation & safety boundaries**: Async Polkit completion and widget callbacks hold
//!   `WeakRef`s so torn-down controls are skipped cleanly without retaining widgets or forming
//!   reference cycles. OS timezone mutations skip cleanly when `runtime.read_only_mode` is set,
//!   and dynamic timezone/error strings pass through `sanitize` formatters before reaching labels.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;

use super::super::QUICK_TIMEZONES;
use super::TzControlsState;
use super::sanitize::{
    format_bar_tz_switched_msg, format_sync_mode_msg, format_sys_tz_error_msg,
    format_sys_tz_updated_msg,
};
use super::selectors::{BarSelectorWidgets, PillButtonList, SysSelectorWidgets};
use crate::domains::set_pill_active;
use crate::runtime::StudioRuntime;

fn set_active_pill(pills: &PillButtonList, active_iana: &str) {
    for (z, weak_btn) in pills.iter() {
        if let Some(btn) = weak_btn.upgrade() {
            set_pill_active(&btn, *z == active_iana);
        }
    }
}

fn find_pill_button(pills: &PillButtonList, iana: &str) -> Option<gtk4::Button> {
    pills
        .iter()
        .find(|(z, _)| *z == iana)
        .and_then(|(_, weak_btn)| weak_btn.upgrade())
}

/// Wire Row A: OS system timezone quick pills, dropdown, and Polkit apply button.
pub(super) fn wire_system_timezone_controls(
    runtime: &StudioRuntime,
    state: &TzControlsState,
    ui: &SysSelectorWidgets,
    tz_status_lbl: &gtk4::Label,
    refresh_previews: &Rc<dyn Fn()>,
) {
    let loc = state.loc;

    for &(iana, _, _) in QUICK_TIMEZONES {
        if let Some(btn) = find_pill_button(&ui.sys_pill_buttons, iana) {
            let sel_sys = Rc::clone(&state.selected_sys_tz);
            let pills = Rc::clone(&ui.sys_pill_buttons);
            let zones = Rc::clone(&state.all_zones);
            let dd_w = ui.sys_dropdown.downgrade();
            let guard = Rc::clone(&state.updating_ui);
            btn.connect_clicked(move |_| {
                *sel_sys.borrow_mut() = iana.to_string();
                guard.set(true);
                set_active_pill(&pills, iana);
                if let (Some(dd), Some(pos)) = (dd_w.upgrade(), zones.iter().position(|z| z == iana))
                {
                    dd.set_selected(pos as u32);
                }
                guard.set(false);
            });
        }
    }

    {
        let sel_sys = Rc::clone(&state.selected_sys_tz);
        let pills = Rc::clone(&ui.sys_pill_buttons);
        let zones = Rc::clone(&state.all_zones);
        let guard = Rc::clone(&state.updating_ui);
        ui.sys_dropdown.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(tz) = zones.get(idx) {
                *sel_sys.borrow_mut() = tz.clone();
                set_active_pill(&pills, tz.as_str());
            }
        });
    }

    {
        let rt = runtime.clone();
        let sel_sys = Rc::clone(&state.selected_sys_tz);
        let act_sys = Rc::clone(&state.active_sys_tz);
        let sync_ref = Rc::clone(&state.clock_sync_state);
        let clk_ref = Rc::clone(&state.active_clock_tz);
        let st_w = tz_status_lbl.downgrade();
        let refresh = Rc::clone(refresh_previews);
        let apply_btn_w = ui.apply_sys_btn.downgrade();
        ui.apply_sys_btn.connect_clicked(move |_| {
            let (Some(st_lbl), Some(apply_btn_ref)) = (st_w.upgrade(), apply_btn_w.upgrade()) else {
                return;
            };
            if rt.read_only_mode {
                st_lbl.set_text(tr(
                    loc,
                    "预览模式：已跳过系统时区变更。",
                    "Preview mode: skipped system timezone change.",
                ));
                return;
            }
            let target = sel_sys.borrow().clone();
            let synced = sync_ref.get();
            let clk = if synced {
                None
            } else {
                Some(clk_ref.borrow().clone())
            };
            apply_btn_ref.set_sensitive(false);
            st_lbl.set_text(tr(
                loc,
                "正在请求鉴权并更新系统时区...",
                "Requesting authentication to update system timezone...",
            ));
            let act_done = Rc::clone(&act_sys);
            let st_done_w = st_lbl.downgrade();
            let ref_done = Rc::clone(&refresh);
            let btn_done_w = apply_btn_ref.downgrade();
            rt.apply_system_timezone_async(target, synced, clk, move |res| {
                if let Some(btn_done) = btn_done_w.upgrade() {
                    btn_done.set_sensitive(true);
                }
                match res {
                    Ok(live_tz) => {
                        *act_done.borrow_mut() = live_tz.clone();
                        ref_done();
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.set_text(&format_sys_tz_updated_msg(&live_tz, loc));
                        }
                    }
                    Err(err) => {
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.set_text(&format_sys_tz_error_msg(&err, loc));
                        }
                    }
                }
            });
        });
    }
}

/// Wire Row B: status-bar sync switch, manual quick pills, and manual dropdown.
pub(super) fn wire_bar_timezone_controls(
    runtime: &StudioRuntime,
    state: &TzControlsState,
    ui: &BarSelectorWidgets,
    tz_status_lbl: &gtk4::Label,
    refresh_previews: &Rc<dyn Fn()>,
) {
    let loc = state.loc;

    {
        let rt = runtime.clone();
        let sync_ref = Rc::clone(&state.clock_sync_state);
        let clk_ref = Rc::clone(&state.active_clock_tz);
        let m_box_w = ui.manual_box.downgrade();
        let st_w = tz_status_lbl.downgrade();
        let refresh = Rc::clone(refresh_previews);
        ui.sync_switch.connect_state_set(move |_sw, synced| {
            sync_ref.set(synced);
            if let Some(m_box) = m_box_w.upgrade() {
                m_box.set_sensitive(!synced);
            }
            let clk = clk_ref.borrow().clone();
            rt.persist_and_broadcast_clock_timezone(
                synced,
                if synced { None } else { Some(clk.clone()) },
            );
            refresh();
            if let Some(st_lbl) = st_w.upgrade() {
                st_lbl.set_text(&format_sync_mode_msg(synced, &clk, loc));
            }
            gtk4::glib::Propagation::Proceed
        });
    }

    for &(iana, _, _) in QUICK_TIMEZONES {
        if let Some(btn) = find_pill_button(&ui.bar_pill_buttons, iana) {
            let rt = runtime.clone();
            let sync_ref = Rc::clone(&state.clock_sync_state);
            let clk_ref = Rc::clone(&state.active_clock_tz);
            let pills = Rc::clone(&ui.bar_pill_buttons);
            let zones = Rc::clone(&state.all_zones);
            let dd_w = ui.bar_dropdown.downgrade();
            let guard = Rc::clone(&state.updating_ui);
            let st_w = tz_status_lbl.downgrade();
            let refresh = Rc::clone(refresh_previews);
            btn.connect_clicked(move |_| {
                *clk_ref.borrow_mut() = iana.to_string();
                guard.set(true);
                set_active_pill(&pills, iana);
                if let (Some(dd), Some(pos)) = (dd_w.upgrade(), zones.iter().position(|z| z == iana))
                {
                    dd.set_selected(pos as u32);
                }
                guard.set(false);
                if !sync_ref.get() {
                    rt.persist_and_broadcast_clock_timezone(false, Some(iana.to_string()));
                    refresh();
                    if let Some(st_lbl) = st_w.upgrade() {
                        st_lbl.set_text(&format_bar_tz_switched_msg(iana, loc));
                    }
                }
            });
        }
    }

    {
        let rt = runtime.clone();
        let sync_ref = Rc::clone(&state.clock_sync_state);
        let clk_ref = Rc::clone(&state.active_clock_tz);
        let pills = Rc::clone(&ui.bar_pill_buttons);
        let zones = Rc::clone(&state.all_zones);
        let guard = Rc::clone(&state.updating_ui);
        let st_w = tz_status_lbl.downgrade();
        let refresh = Rc::clone(refresh_previews);
        ui.bar_dropdown.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(tz) = zones.get(idx) {
                *clk_ref.borrow_mut() = tz.clone();
                set_active_pill(&pills, tz.as_str());
                if !sync_ref.get() {
                    rt.persist_and_broadcast_clock_timezone(false, Some(tz.clone()));
                    refresh();
                    if let Some(st_lbl) = st_w.upgrade() {
                        st_lbl.set_text(&format_bar_tz_switched_msg(tz, loc));
                    }
                }
            }
        });
    }
}
