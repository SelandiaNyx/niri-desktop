//! Selection and rescans. A fresh scan destroys the previous controls and
//! undo snapshot. No old callback may bind a path to a new physical device.

use super::super::{
    rgb_helpers::{eligible_mice, format_rgb_summary_badge},
    rgb_razer_section::build_razer_subsection,
};
use crate::domains::{BadgeKind, DomainCoordinator, clear_box_children, set_badge_state};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{HidrawDeviceInfo, KnownDriver};
use std::{cell::Cell, rc::Rc};

pub(super) fn bind(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    panel: &gtk4::Box,
    badge: &gtk4::Label,
    button: &gtk4::Button,
    initial: Option<&[HidrawDeviceInfo]>,
    loc: UiLocale,
) {
    if let Some(devices) = initial {
        render(runtime, coord, panel, badge, devices, loc);
    }
    let controller = coord.clone();
    let rt = runtime.clone();
    let panel = panel.downgrade();
    let badge = badge.downgrade();
    let seq = Rc::new(Cell::new(0_u64));
    let refresh = move |btn: &gtk4::Button| {
        if !btn.is_sensitive() {
            return;
        }
        let (Some(panel), Some(badge)) = (panel.upgrade(), badge.upgrade()) else {
            return;
        };
        btn.set_sensitive(false);
        clear_box_children(&panel);
        let (kind, text) = format_rgb_summary_badge(None, loc);
        set_badge_state(&badge, kind, &text);
        let id = seq.get().wrapping_add(1);
        seq.set(id);
        let latest = seq.clone();
        let btn = btn.downgrade();
        let panel = panel.downgrade();
        let badge = badge.downgrade();
        let coord = controller.clone();
        let rt_done = rt.clone();
        controller.spawn_scoped(
            &rt,
            async {
                tokio::task::spawn_blocking(niridesk_rgb::probe_hidraw_devices)
                    .await
                    .ok()
                    .and_then(Result::ok)
            },
            move |result| {
                let (Some(button), Some(panel), Some(badge)) =
                    (btn.upgrade(), panel.upgrade(), badge.upgrade())
                else {
                    return;
                };
                if latest.get() != id {
                    return;
                }
                button.set_sensitive(true);
                if let Some(devices) = result {
                    render(&rt_done, &coord, &panel, &badge, &devices, loc);
                } else {
                    set_badge_state(
                        &badge,
                        BadgeKind::Warn,
                        tr(loc, "扫描不可用", "Scan unavailable"),
                    );
                    hint(
                        &panel,
                        tr(
                            loc,
                            "无法读取设备清单，请稍后重试。",
                            "Could not read device information. Try again later.",
                        ),
                    );
                }
            },
        );
    };
    if initial.is_none() {
        refresh(button);
    }
    button.connect_clicked(refresh);
}

fn hint(panel: &gtk4::Box, text: &str) {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_wrap(true);
    label.set_xalign(0.0);
    panel.append(&label);
}

fn render(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    panel: &gtk4::Box,
    badge: &gtk4::Label,
    devices: &[HidrawDeviceInfo],
    loc: UiLocale,
) {
    clear_box_children(panel);
    let (kind, text) = format_rgb_summary_badge(Some(devices), loc);
    set_badge_state(badge, kind, &text);
    let mice = eligible_mice(devices);
    if mice.is_empty() {
        hint(
            panel,
            if devices
                .iter()
                .any(|d| d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed)
            {
                tr(
                    loc,
                    "检测到鼠标，但无法确认控制接口或设备节点。不会向它发送命令，请在连接稳定后重新扫描。",
                    "A mouse was detected, but its control interface could not be verified. No commands will be sent. Rescan after reconnecting.",
                )
            } else {
                tr(
                    loc,
                    "未检测到支持的鼠标。连接 Razer 炼狱蝰蛇 V3 极速版后可重新扫描。",
                    "No supported mouse found. Connect a Razer DeathAdder V3 HyperSpeed and rescan.",
                )
            },
        );
        return;
    }
    if let [mouse] = &mice[..] {
        build_razer_subsection(runtime, coord, panel, mouse, loc);
        return;
    }

    // Do not choose the first matching mouse on a multi-device host.
    let mut labels = vec![tr(loc, "选择鼠标…", "Choose a mouse…").to_string()];
    labels.extend(
        mice.iter()
            .filter_map(|device| device.control.as_ref().map(|target| target.label())),
    );
    let options: Vec<_> = labels.iter().map(String::as_str).collect();
    let picker = gtk4::DropDown::from_strings(&options);
    picker.add_css_class("nd-user-content");
    picker.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "选择鼠标",
        "Choose mouse",
    ))]);
    panel.append(&picker);
    let group = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    panel.append(&group);
    let group = group.downgrade();
    let mice: Vec<_> = mice.into_iter().cloned().collect();
    let runtime = runtime.clone();
    let coord = coord.clone();
    picker.connect_selected_notify(move |dd| {
        let Some(group) = group.upgrade() else { return };
        clear_box_children(&group);
        if let Some(mouse) = dd
            .selected()
            .checked_sub(1)
            .and_then(|index| mice.get(index as usize))
        {
            build_razer_subsection(&runtime, &coord, &group, mouse, loc);
        }
    });
}
