//! OS system timezone and status-bar display timezone selector widgets for
//! `appearance::identity_account::timezone_controls`.
//!
//! - **Owns**: `PillButtonList`, `SysSelectorWidgets`, `BarSelectorWidgets`, and
//!   `build_timezone_selectors` (plus shared `FlowBox` quick-pill and searchable `DropDown`
//!   constructors).
//! - **Does NOT own**: Live clock preview grid (`preview_grid.rs`), signal handlers / async
//!   mutations (`wiring.rs`), or Bidi sanitization (`sanitize.rs`).
//! - **Fault-isolation & safety boundaries**: Stores `WeakRef<gtk4::Button>` entries for quick
//!   pills so button click closures do not create strong reference cycles back to themselves.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::{QUICK_TIMEZONES, set_flow_children_unfocusable};
use crate::domains::{build_group_label, build_list, make_pill_button, set_pointer};

/// Weak-referenced quick-timezone pill buttons keyed by IANA timezone ID.
pub(super) type PillButtonList = Rc<Vec<(&'static str, gtk4::glib::WeakRef<gtk4::Button>)>>;

/// Widget handles for Row A (OS global system timezone).
pub(super) struct SysSelectorWidgets {
    pub(super) refresh: gtk4::Button,
    pub(super) undo: gtk4::Button,
    pub(super) apply_sys_btn: gtk4::Button,
    pub(super) sys_pill_buttons: PillButtonList,
    pub(super) sys_dropdown: gtk4::DropDown,
}

/// Widget handles for Row B (status bar, calendar, and lockscreen display timezone).
pub(super) struct BarSelectorWidgets {
    pub(super) undo: gtk4::Button,
    pub(super) sync_switch: gtk4::Switch,
    pub(super) manual_box: gtk4::Box,
    pub(super) bar_pill_buttons: PillButtonList,
    pub(super) bar_dropdown: gtk4::DropDown,
}

fn build_quick_pills_flow(active_tz: &str, loc: UiLocale) -> (gtk4::FlowBox, PillButtonList) {
    let flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    let mut buttons = Vec::with_capacity(QUICK_TIMEZONES.len());
    for &(iana, zh, en) in QUICK_TIMEZONES {
        let btn = make_pill_button(tr(loc, zh, en), active_tz == iana);
        flow.insert(&btn, -1);
        buttons.push((iana, btn.downgrade()));
    }
    set_flow_children_unfocusable(&flow);
    (flow, Rc::new(buttons))
}

fn build_zone_dropdown(
    label_text: &str,
    tooltip_text: &str,
    zone_strs: &[&str],
    all_zones: &[String],
    selected_tz: &str,
) -> (gtk4::Box, gtk4::DropDown) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let lbl = gtk4::Label::new(Some(label_text));
    lbl.add_css_class("nd-caption");
    lbl.set_wrap(true);
    lbl.set_xalign(0.0);

    let model = gtk4::StringList::new(zone_strs);
    let expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let dropdown = gtk4::DropDown::new(Some(model), Some(expr));
    dropdown.set_enable_search(true);
    dropdown.add_css_class("nd-user-content");
    dropdown.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    dropdown.set_hexpand(true);
    dropdown.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[lbl.upcast_ref()])]);
    dropdown.set_tooltip_text(Some(tooltip_text));
    set_pointer(&dropdown);

    if let Some(pos) = all_zones.iter().position(|z| z == selected_tz) {
        dropdown.set_selected(pos as u32);
    }

    row.append(&lbl);
    row.append(&dropdown);
    (row, dropdown)
}

/// Build and append the hairline-grouped dual timezone control rows to `tz_body`.
pub(super) fn build_timezone_selectors(
    tz_body: &gtk4::Box,
    init_sys_tz: &str,
    init_sync: bool,
    init_clock_tz: &str,
    all_zones: &[String],
    loc: UiLocale,
) -> (SysSelectorWidgets, BarSelectorWidgets) {
    tz_body.append(&build_group_label(tr(loc, "时区配置", "Timezone Controls")));
    let tz_list = build_list();
    let zone_strs: Vec<&str> = all_zones.iter().map(String::as_str).collect();

    // Row A: OS System Timezone Selector
    let sys_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    sys_pane.add_css_class("nd-row");

    let sys_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sys_lbl = gtk4::Label::new(Some(tr(loc, "系统全局时区", "System Global Timezone")));
    sys_lbl.add_css_class("nd-row-title");
    sys_lbl.set_halign(gtk4::Align::Start);
    sys_lbl.set_hexpand(true);

    let action = |name: &str, title: &str| {
        let button = gtk4::Button::from_icon_name(name);
        button.set_tooltip_text(Some(title));
        button.update_property(&[gtk4::accessible::Property::Label(title)]);
        button.set_valign(gtk4::Align::Center);
        set_pointer(&button);
        button
    };
    let refresh = action("view-refresh-symbolic", tr(loc, "刷新系统与时钟时区", "Refresh system and clock time zones"));
    let undo_sys = action("edit-undo-symbolic", tr(loc, "恢复上一个系统时区", "Restore previous system time zone"));
    let undo_bar = action("edit-undo-symbolic", tr(loc, "撤销时钟变更", "Undo clock change"));
    let apply_sys_btn = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
    apply_sys_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_sys_btn);
    sys_hdr.append(&sys_lbl);
    sys_lbl.set_wrap(true);
    sys_hdr.append(&refresh);
    sys_hdr.append(&undo_sys);
    sys_hdr.append(&apply_sys_btn);
    sys_pane.append(&sys_hdr);

    let (sys_pills_flow, sys_pill_buttons) = build_quick_pills_flow(init_sys_tz, loc);
    sys_pane.append(&sys_pills_flow);

    let (sys_drop_row, sys_dropdown) = build_zone_dropdown(
        tr(loc, "完整时区列表：", "All Timezones:"),
        tr(
            loc,
            "选择全局系统时区 (需要 Polkit 鉴权)",
            "Select OS system timezone (requires Polkit authentication)",
        ),
        &zone_strs,
        all_zones,
        init_sys_tz,
    );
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
    bar_lbl.set_wrap(true);
    bar_hdr.append(&undo_bar);
    bar_hdr.append(&sync_switch);
    bar_pane.append(&bar_hdr);

    let manual_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    manual_box.set_sensitive(!init_sync);

    let (bar_pills_flow, bar_pill_buttons) = build_quick_pills_flow(init_clock_tz, loc);
    manual_box.append(&bar_pills_flow);

    let (bar_drop_row, bar_dropdown) = build_zone_dropdown(
        tr(loc, "手动选择时钟时区：", "Manual Clock Timezone:"),
        tr(
            loc,
            "手动指定状态栏与锁屏显示时区",
            "Manually choose display timezone for status bar and lockscreen",
        ),
        &zone_strs,
        all_zones,
        init_clock_tz,
    );
    manual_box.append(&bar_drop_row);
    bar_pane.append(&manual_box);
    tz_list.append(&bar_pane);
    tz_body.append(&tz_list);

    (
        SysSelectorWidgets {
            refresh,
            undo: undo_sys,
            apply_sys_btn,
            sys_pill_buttons,
            sys_dropdown,
        },
        BarSelectorWidgets {
            undo: undo_bar,
            sync_switch,
            manual_box,
            bar_pill_buttons,
            bar_dropdown,
        },
    )
}
