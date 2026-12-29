//! Bluetooth battery reports are optional and device-dependent. This link
//! navigates to already available readings. The separate panel governs one
//! explicitly reviewed configuration field. Never start or restart BlueZ,
//! and never interpret a missing battery as a disabled daemon feature.

mod copy;
mod panel;
#[cfg(test)]
mod tests;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::system_ops::config_manager::bluez_experimental::{
    PATH, Problem, Review, Setting, State,
};
pub(super) use panel::build;

use crate::domains::{DomainCoordinator, build_list, build_list_row, make_pill_button};

pub(super) fn battery_link(coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    let list = build_list();
    let row = build_list_row(
        Some("battery-good-symbolic"),
        tr(loc, "蓝牙外设电量", "Bluetooth battery levels"),
        Some(tr(
            loc,
            "仅显示设备已报告的电量。查看时不会启动或重启蓝牙服务。",
            "View reported levels without starting or restarting Bluetooth.",
        )),
        false,
    );
    let button = make_pill_button(tr(loc, "无线电量中心", "Battery Hub"), false);
    button.set_valign(gtk4::Align::Center);
    let jump = coord.clone();
    button.connect_clicked(move |_| {
        jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
    });
    row.trailing.append(&button);
    list.append(&row.root);
    list
}
