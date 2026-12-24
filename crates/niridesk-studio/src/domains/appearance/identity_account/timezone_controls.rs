//! Domain 1 Sub-tab 4 — Dual Live Clock Preview Grid & OS / Status-Bar Timezone Controls.
//!
//! - **Owns**: `attach_dual_timezone_section` (dual live clock preview grid, OS & status-bar
//!   quick-timezone pill flows + searchable `DropDown`s, sync switch, `is_mapped()`-guarded 1s
//!   live clock timer, Polkit OS timezone application, and instant status-bar timezone broadcast).
//! - **Does NOT own**: Hostname / NTP / OS identity strip (`timezone_card.rs`) or user account
//!   controls (`user_account_card.rs`).
//! - **Fault-isolation & safety boundaries**: Live timer holds only a `WeakRef` to `tz_card` and
//!   returns `ControlFlow::Break` when destroyed; OS timezone mutations skip cleanly in read-only mode.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::{
    QUICK_TIMEZONES, format_live_clock_preview, localized_timezone_label,
    set_flow_children_unfocusable,
};
use crate::domains::{build_group_label, build_list, make_pill_button, set_pill_active, set_pointer};
use crate::runtime::StudioRuntime;

/// Attach dual live clock preview grid, OS & status-bar timezone controls, and status label
/// to `tz_body`. Returns the shared status label for hostname/NTP feedback.
#[allow(clippy::too_many_arguments)]
pub(super) fn attach_dual_timezone_section(
    runtime: &StudioRuntime,
    tz_card: &gtk4::Box,
    tz_body: &gtk4::Box,
    mode_badge: &gtk4::Label,
    init_sys_tz: &str,
    init_sync: bool,
    init_clock_tz: &str,
    all_zones: Rc<Vec<String>>,
    loc: UiLocale,
) -> gtk4::Label {
    let active_sys_tz = Rc::new(RefCell::new(init_sys_tz.to_string()));
    let selected_sys_tz = Rc::new(RefCell::new(init_sys_tz.to_string()));
    let clock_sync_state = Rc::new(Cell::new(init_sync));
    let active_clock_tz = Rc::new(RefCell::new(init_clock_tz.to_string()));
    let updating_ui = Rc::new(Cell::new(false));

    // Live Dual-Clock Preview Grid (`.nd-inset`)
    let preview_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let sys_preview = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    sys_preview.add_css_class("nd-inset");
    let sys_p_title = gtk4::Label::new(Some(tr(
        loc,
        "系统全局时间（浏览器与应用）",
        "OS System Time (Browsers & Apps)",
    )));
    sys_p_title.add_css_class("nd-caption");
    sys_p_title.set_halign(gtk4::Align::Start);
    let sys_p_time = gtk4::Label::new(Some(&format_live_clock_preview(init_sys_tz, loc)));
    sys_p_time.add_css_class("nd-row-title");
    sys_p_time.add_css_class("nd-tabular");
    sys_p_time.set_halign(gtk4::Align::Start);
    let sys_p_tz = gtk4::Label::new(Some(&localized_timezone_label(init_sys_tz, loc)));
    sys_p_tz.add_css_class("nd-caption");
    sys_p_tz.set_halign(gtk4::Align::Start);
    sys_preview.append(&sys_p_title);
    sys_preview.append(&sys_p_time);
    sys_preview.append(&sys_p_tz);

    let bar_preview = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    bar_preview.add_css_class("nd-inset");
    let bar_p_title = gtk4::Label::new(Some(tr(
        loc,
        "状态栏、日历与锁屏显示时间",
        "Status Bar, Calendar & Lockscreen Time",
    )));
    bar_p_title.add_css_class("nd-caption");
    bar_p_title.set_halign(gtk4::Align::Start);
    let init_eff_bar_tz = if init_sync { init_sys_tz } else { init_clock_tz };
    let bar_p_time = gtk4::Label::new(Some(&format_live_clock_preview(init_eff_bar_tz, loc)));
    bar_p_time.add_css_class("nd-row-title");
    bar_p_time.add_css_class("nd-tabular");
    bar_p_time.set_halign(gtk4::Align::Start);
    let bar_p_tz = gtk4::Label::new(Some(&if init_sync {
        match loc {
            UiLocale::ZhCn => format!("跟随系统（{}）", localized_timezone_label(init_sys_tz, loc)),
            UiLocale::EnUs => format!("Synced ({})", localized_timezone_label(init_sys_tz, loc)),
        }
    } else {
        localized_timezone_label(init_clock_tz, loc)
    }));
    bar_p_tz.add_css_class("nd-caption");
    bar_p_tz.set_halign(gtk4::Align::Start);
    bar_preview.append(&bar_p_title);
    bar_preview.append(&bar_p_time);
    bar_preview.append(&bar_p_tz);

    preview_grid.attach(&sys_preview, 0, 0, 1, 1);
    preview_grid.attach(&bar_preview, 1, 0, 1, 1);
    tz_body.append(&preview_grid);

    // Dual Timezone Controls in one hairline-grouped `.nd-list`
    tz_body.append(&build_group_label(tr(loc, "时区配置", "Timezone Controls")));
    let tz_list = build_list();

    // Row A: OS System Timezone Selector
    let sys_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    sys_pane.add_css_class("nd-row");

    let sys_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sys_lbl = gtk4::Label::new(Some(tr(
        loc,
        "系统全局时区",
        "System Global Timezone",
    )));
    sys_lbl.add_css_class("nd-row-title");
    sys_lbl.set_halign(gtk4::Align::Start);
    sys_lbl.set_hexpand(true);

    let apply_sys_btn = gtk4::Button::with_label(tr(
        loc,
        "应用系统时区",
        "Apply System Timezone",
    ));
    apply_sys_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_sys_btn);
    sys_hdr.append(&sys_lbl);
    sys_hdr.append(&apply_sys_btn);
    sys_pane.append(&sys_hdr);

    let sys_pills_flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    let sys_pill_buttons: Rc<RefCell<Vec<(&'static str, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for &(iana, zh, en) in QUICK_TIMEZONES {
        let btn = make_pill_button(tr(loc, zh, en), init_sys_tz == iana);
        sys_pills_flow.insert(&btn, -1);
        sys_pill_buttons.borrow_mut().push((iana, btn));
    }
    set_flow_children_unfocusable(&sys_pills_flow);
    sys_pane.append(&sys_pills_flow);

    let sys_drop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sys_drop_lbl = gtk4::Label::new(Some(tr(loc, "完整时区列表：", "All Timezones:")));
    sys_drop_lbl.add_css_class("nd-caption");
    let zone_strs: Vec<&str> = all_zones.iter().map(String::as_str).collect();
    let sys_model = gtk4::StringList::new(&zone_strs);
    let sys_expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let sys_dropdown = gtk4::DropDown::new(Some(sys_model), Some(sys_expr));
    sys_dropdown.set_enable_search(true);
    sys_dropdown.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    sys_dropdown.set_hexpand(true);
    sys_dropdown.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        sys_drop_lbl.upcast_ref(),
    ])]);
    sys_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择全局系统时区 (需要 Polkit 鉴权)",
        "Select OS system timezone (requires Polkit authentication)",
    )));
    set_pointer(&sys_dropdown);
    if let Some(pos) = all_zones.iter().position(|z| z == init_sys_tz) {
        sys_dropdown.set_selected(pos as u32);
    }
    sys_drop_row.append(&sys_drop_lbl);
    sys_drop_row.append(&sys_dropdown);
    sys_pane.append(&sys_drop_row);
    tz_list.append(&sys_pane);

    // Row B: Status Bar & Lockscreen Display Timezone
    let bar_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    bar_pane.add_css_class("nd-row");

    let bar_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let bar_hdr_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bar_hdr_col.set_hexpand(true);
    let bar_lbl = gtk4::Label::new(Some(tr(
        loc,
        "状态栏时钟与系统时区同步",
        "Sync Status Bar Clock with System Timezone",
    )));
    bar_lbl.add_css_class("nd-row-title");
    bar_lbl.set_halign(gtk4::Align::Start);
    let bar_sub = gtk4::Label::new(Some(tr(
        loc,
        "关闭后可手动指定状态栏、日历与锁屏的显示时区，不影响浏览器和应用的系统时区。",
        "Disable to manually choose a display timezone for the status bar, calendar, and lockscreen without affecting browsers.",
    )));
    bar_sub.add_css_class("nd-caption");
    bar_sub.set_halign(gtk4::Align::Start);
    bar_sub.set_wrap(true);
    bar_hdr_col.append(&bar_lbl);
    bar_hdr_col.append(&bar_sub);

    let sync_switch = gtk4::Switch::builder()
        .active(init_sync)
        .valign(gtk4::Align::Center)
        .build();
    sync_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bar_lbl.upcast_ref(),
    ])]);
    sync_switch.set_tooltip_text(Some(tr(
        loc,
        "开启时状态栏与锁屏时钟自动跟随系统时区",
        "Sync status bar and lockscreen clock with system timezone",
    )));
    set_pointer(&sync_switch);
    bar_hdr.append(&bar_hdr_col);
    bar_hdr.append(&sync_switch);
    bar_pane.append(&bar_hdr);

    let manual_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    manual_box.set_sensitive(!init_sync);

    let bar_pills_flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    let bar_pill_buttons: Rc<RefCell<Vec<(&'static str, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for &(iana, zh, en) in QUICK_TIMEZONES {
        let btn = make_pill_button(tr(loc, zh, en), init_clock_tz == iana);
        bar_pills_flow.insert(&btn, -1);
        bar_pill_buttons.borrow_mut().push((iana, btn));
    }
    set_flow_children_unfocusable(&bar_pills_flow);
    manual_box.append(&bar_pills_flow);

    let bar_drop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let bar_drop_lbl = gtk4::Label::new(Some(tr(
        loc,
        "手动选择时钟时区：",
        "Manual Clock Timezone:",
    )));
    bar_drop_lbl.add_css_class("nd-caption");
    let bar_model = gtk4::StringList::new(&zone_strs);
    let bar_expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let bar_dropdown = gtk4::DropDown::new(Some(bar_model), Some(bar_expr));
    bar_dropdown.set_enable_search(true);
    bar_dropdown.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    bar_dropdown.set_hexpand(true);
    bar_dropdown.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bar_drop_lbl.upcast_ref(),
    ])]);
    bar_dropdown.set_tooltip_text(Some(tr(
        loc,
        "手动指定状态栏与锁屏显示时区",
        "Manually choose display timezone for status bar and lockscreen",
    )));
    set_pointer(&bar_dropdown);
    if let Some(pos) = all_zones.iter().position(|z| z == init_clock_tz) {
        bar_dropdown.set_selected(pos as u32);
    }
    bar_drop_row.append(&bar_drop_lbl);
    bar_drop_row.append(&bar_dropdown);
    manual_box.append(&bar_drop_row);
    bar_pane.append(&manual_box);
    tz_list.append(&bar_pane);
    tz_body.append(&tz_list);

    let tz_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "更改主机名、网络自动校时或系统时区将弹出系统鉴权窗口；状态栏时钟时区即时生效。",
        "Changing hostname, network time sync, or OS timezone requests Polkit authentication; status bar clock updates apply immediately.",
    )));
    tz_status_lbl.add_css_class("nd-caption");
    tz_status_lbl.set_halign(gtk4::Align::Start);
    tz_status_lbl.set_wrap(true);
    tz_body.append(&tz_status_lbl);

    let refresh_previews: Rc<dyn Fn()> = {
        let sys_tz_ref = Rc::clone(&active_sys_tz);
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_tz_ref = Rc::clone(&active_clock_tz);
        let sys_t = sys_p_time;
        let sys_l = sys_p_tz;
        let bar_t = bar_p_time;
        let bar_l = bar_p_tz;
        let badge = mode_badge.clone();
        Rc::new(move || {
            let sys = sys_tz_ref.borrow().clone();
            let synced = sync_ref.get();
            let clk = clk_tz_ref.borrow().clone();
            let eff_bar = if synced { sys.as_str() } else { clk.as_str() };
            sys_t.set_text(&format_live_clock_preview(&sys, loc));
            sys_l.set_text(&localized_timezone_label(&sys, loc));
            bar_t.set_text(&format_live_clock_preview(eff_bar, loc));
            bar_l.set_text(&if synced {
                match loc {
                    UiLocale::ZhCn => format!("跟随系统（{}）", localized_timezone_label(&sys, loc)),
                    UiLocale::EnUs => format!("Synced ({})", localized_timezone_label(&sys, loc)),
                }
            } else {
                localized_timezone_label(&clk, loc)
            });
            badge.set_text(if synced {
                tr(loc, "时钟已同步系统", "Clock Synced")
            } else {
                tr(loc, "时钟独立显示", "Independent Clock")
            });
            if synced {
                badge.add_css_class("nd-badge-ok");
            } else {
                badge.remove_css_class("nd-badge-ok");
            }
        })
    };

    {
        let card_weak = tz_card.downgrade();
        let refresh = Rc::clone(&refresh_previews);
        let timer_slot: Rc<RefCell<Option<gtk4::glib::SourceId>>> = Rc::new(RefCell::new(None));
        let timer_cb = Rc::clone(&timer_slot);
        let sid = gtk4::glib::timeout_add_seconds_local(1, move || {
            let Some(card) = card_weak.upgrade() else {
                *timer_cb.borrow_mut() = None;
                return gtk4::glib::ControlFlow::Break;
            };
            if card.is_mapped() {
                refresh();
            }
            gtk4::glib::ControlFlow::Continue
        });
        *timer_slot.borrow_mut() = Some(sid);
        let timer_destroy = Rc::clone(&timer_slot);
        tz_card.connect_destroy(move |_| {
            if let Some(id) = timer_destroy.borrow_mut().take() {
                id.remove();
            }
        });
    }

    for &(iana, _, _) in QUICK_TIMEZONES {
        if let Some((_, btn)) = sys_pill_buttons
            .borrow()
            .iter()
            .find(|(z, _)| *z == iana)
            .cloned()
        {
            let sel_sys = Rc::clone(&selected_sys_tz);
            let pills = Rc::clone(&sys_pill_buttons);
            let zones = Rc::clone(&all_zones);
            let dd = sys_dropdown.clone();
            let guard = Rc::clone(&updating_ui);
            btn.connect_clicked(move |_| {
                *sel_sys.borrow_mut() = iana.to_string();
                guard.set(true);
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == iana);
                }
                if let Some(pos) = zones.iter().position(|z| z == iana) {
                    dd.set_selected(pos as u32);
                }
                guard.set(false);
            });
        }
    }

    {
        let sel_sys = Rc::clone(&selected_sys_tz);
        let pills = Rc::clone(&sys_pill_buttons);
        let zones = Rc::clone(&all_zones);
        let guard = Rc::clone(&updating_ui);
        sys_dropdown.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(tz) = zones.get(idx) {
                *sel_sys.borrow_mut() = tz.clone();
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == tz.as_str());
                }
            }
        });
    }

    {
        let rt = runtime.clone();
        let sel_sys = Rc::clone(&selected_sys_tz);
        let act_sys = Rc::clone(&active_sys_tz);
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let st_lbl = tz_status_lbl.clone();
        let refresh = Rc::clone(&refresh_previews);
        let apply_btn_ref = apply_sys_btn.clone();
        apply_sys_btn.connect_clicked(move |_| {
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
            let st_done = st_lbl.clone();
            let ref_done = Rc::clone(&refresh);
            let btn_done = apply_btn_ref.clone();
            rt.apply_system_timezone_async(target, synced, clk, move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(live_tz) => {
                        *act_done.borrow_mut() = live_tz.clone();
                        ref_done();
                        let label = localized_timezone_label(&live_tz, loc);
                        st_done.set_text(&match loc {
                            UiLocale::ZhCn => {
                                format!("系统时区已更新为 {label}；重启浏览器后网页即可读取新时区。")
                            }
                            UiLocale::EnUs => {
                                format!("System timezone updated to {label}; restart browsers for web pages to pick it up.")
                            }
                        });
                    }
                    Err(err) => {
                        st_done.set_text(&match loc {
                            UiLocale::ZhCn => {
                                format!("系统时区切换未完成（可能已取消鉴权）：{err}")
                            }
                            UiLocale::EnUs => {
                                format!("System timezone update failed or canceled: {err}")
                            }
                        });
                    }
                }
            });
        });
    }

    {
        let rt = runtime.clone();
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let m_box = manual_box;
        let st_lbl = tz_status_lbl.clone();
        let refresh = Rc::clone(&refresh_previews);
        sync_switch.connect_state_set(move |_sw, synced| {
            sync_ref.set(synced);
            m_box.set_sensitive(!synced);
            let clk = clk_ref.borrow().clone();
            rt.persist_and_broadcast_clock_timezone(synced, if synced { None } else { Some(clk.clone()) });
            refresh();
            st_lbl.set_text(&if synced {
                tr(
                    loc,
                    "状态栏、日历与锁屏时钟已恢复与系统时区同步。",
                    "Status bar, calendar, and lockscreen clock synced with system timezone.",
                )
                .to_string()
            } else {
                let label = localized_timezone_label(&clk, loc);
                match loc {
                    UiLocale::ZhCn => format!("状态栏、日历与锁屏时钟已切换为独立显示：{label}。"),
                    UiLocale::EnUs => format!("Status bar, calendar, and lockscreen clock set independently to {label}."),
                }
            });
            gtk4::glib::Propagation::Proceed
        });
    }

    for &(iana, _, _) in QUICK_TIMEZONES {
        if let Some((_, btn)) = bar_pill_buttons
            .borrow()
            .iter()
            .find(|(z, _)| *z == iana)
            .cloned()
        {
            let rt = runtime.clone();
            let sync_ref = Rc::clone(&clock_sync_state);
            let clk_ref = Rc::clone(&active_clock_tz);
            let pills = Rc::clone(&bar_pill_buttons);
            let zones = Rc::clone(&all_zones);
            let dd = bar_dropdown.clone();
            let guard = Rc::clone(&updating_ui);
            let st_lbl = tz_status_lbl.clone();
            let refresh = Rc::clone(&refresh_previews);
            btn.connect_clicked(move |_| {
                *clk_ref.borrow_mut() = iana.to_string();
                guard.set(true);
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == iana);
                }
                if let Some(pos) = zones.iter().position(|z| z == iana) {
                    dd.set_selected(pos as u32);
                }
                guard.set(false);
                if !sync_ref.get() {
                    rt.persist_and_broadcast_clock_timezone(false, Some(iana.to_string()));
                    refresh();
                    let label = localized_timezone_label(iana, loc);
                    st_lbl.set_text(&match loc {
                        UiLocale::ZhCn => format!("状态栏时钟已即时切换为：{label}。"),
                        UiLocale::EnUs => format!("Status bar clock updated live to {label}."),
                    });
                }
            });
        }
    }

    {
        let rt = runtime.clone();
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let pills = Rc::clone(&bar_pill_buttons);
        let zones = Rc::clone(&all_zones);
        let guard = Rc::clone(&updating_ui);
        let st_lbl = tz_status_lbl.clone();
        let refresh = Rc::clone(&refresh_previews);
        bar_dropdown.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(tz) = zones.get(idx) {
                *clk_ref.borrow_mut() = tz.clone();
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == tz.as_str());
                }
                if !sync_ref.get() {
                    rt.persist_and_broadcast_clock_timezone(false, Some(tz.clone()));
                    refresh();
                    let label = localized_timezone_label(tz, loc);
                    st_lbl.set_text(&match loc {
                        UiLocale::ZhCn => format!("状态栏时钟已即时切换为：{label}。"),
                        UiLocale::EnUs => format!("Status bar clock updated live to {label}."),
                    });
                }
            }
        });
    }

    tz_status_lbl
}
