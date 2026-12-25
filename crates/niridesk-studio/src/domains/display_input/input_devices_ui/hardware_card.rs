//! Card `"input-hardware-inspector"` displaying live `/proc/bus/input/devices` hardware.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{InputDeviceInfo, probe_input_devices};

use super::helpers::{
    INPUT_DEV_NODE_MAX_CHARS, INPUT_DEVICE_NAME_MAX_CHARS, format_input_count_badge,
    input_bus_label, input_category_copy, sanitize_input_device_text,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card,
    clear_box_children, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Build Card `"input-hardware-inspector"` displaying live `/proc/bus/input/devices` hardware.
pub(in super::super) fn build_connected_input_devices_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "已连接输入硬件设备", "Connected Input Hardware Devices"),
        Some(tr(
            loc,
            "直接读取内核输入总线信息，实时识别物理及虚拟键盘、鼠标、触控板、手柄与数位板。",
            "Enumerate physical and virtual keyboards, mice, touchpads, gamepads, and drawing tablets from /proc/bus/input/devices.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "重新探测", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "只读重新读取 /proc/bus/input/devices 以检测新插拔的输入外设",
        "Re-read /proc/bus/input/devices to detect newly connected or disconnected input devices",
    )));
    set_pointer(&refresh_btn);

    actions.append(&count_badge);
    actions.append(&refresh_btn);

    let list_box = build_list();
    let initial_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    initial_row.add_css_class("nd-row");
    let initial_caption = gtk4::Label::new(Some(tr(
        loc,
        "正在读取内核输入设备列表…",
        "Scanning /proc/bus/input/devices...",
    )));
    initial_caption.add_css_class("nd-caption");
    initial_caption.set_halign(gtk4::Align::Start);
    initial_row.append(&initial_caption);
    list_box.append(&initial_row);
    body.append(&list_box);

    // Capture weak widget refs so `refresh_btn -> clicked -> trigger_probe` never forms a strong
    // reference cycle and in-flight probes cannot retain destroyed card widgets.
    let probing = Rc::new(Cell::new(false));
    let trigger_probe: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let badge_weak = count_badge.downgrade();
        let list_weak = list_box.downgrade();
        let btn_weak = refresh_btn.downgrade();
        let probing_c = Rc::clone(&probing);

        Rc::new(move |show_toast: bool| {
            if list_weak.upgrade().is_none() || badge_weak.upgrade().is_none() {
                return;
            }
            if probing_c.replace(true) {
                return;
            }
            if let Some(btn_now) = btn_weak.upgrade() {
                btn_now.set_sensitive(false);
            }

            let badge_done = badge_weak.clone();
            let list_done = list_weak.clone();
            let btn_done = btn_weak.clone();
            let probing_done = Rc::clone(&probing_c);
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_input_devices)
                        .await
                        .unwrap_or_default()
                },
                move |devices: Vec<InputDeviceInfo>| {
                    probing_done.set(false);
                    if let Some(btn_done) = btn_done.upgrade() {
                        btn_done.set_sensitive(true);
                    }

                    let (b_kind, b_txt) = format_input_count_badge(devices.len(), loc);
                    if let Some(badge_done) = badge_done.upgrade() {
                        set_badge_state(&badge_done, b_kind, &b_txt);
                    }

                    let Some(list_done) = list_done.upgrade() else {
                        return;
                    };
                    clear_box_children(&list_done);
                    if devices.is_empty() {
                        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        empty.add_css_class("nd-row");
                        let lbl = gtk4::Label::new(Some(tr(
                            loc,
                            "未检测到可识别的键盘、鼠标、触控板、手柄或数位板设备。",
                            "No keyboards, mice, touchpads, gamepads, or drawing tablets detected.",
                        )));
                        lbl.add_css_class("nd-caption");
                        lbl.set_halign(gtk4::Align::Start);
                        lbl.set_wrap(true);
                        empty.append(&lbl);
                        list_done.append(&empty);
                    } else {
                        for dev in &devices {
                            let (cat_label, icon_name) = input_category_copy(dev.category, loc);
                            // Sanitize untrusted `/proc/bus/input/devices` text against Bidi
                            // override/isolate spoofing and control chars while keeping
                            // `.nd-user-content` intact for locale purity checks.
                            let safe_name = sanitize_input_device_text(
                                &dev.name,
                                INPUT_DEVICE_NAME_MAX_CHARS,
                            );
                            let display_name = if safe_name.is_empty() {
                                "—"
                            } else {
                                &safe_name
                            };
                            let safe_node = sanitize_input_device_text(
                                &dev.dev_node(),
                                INPUT_DEV_NODE_MAX_CHARS,
                            );
                            let display_node = if safe_node.is_empty() {
                                "—"
                            } else {
                                &safe_node
                            };
                            let meta_txt = if dev.vendor_id != 0 || dev.product_id != 0 {
                                format!("{display_node} · {}", dev.vid_pid())
                            } else {
                                display_node.to_string()
                            };
                            let row = build_list_row(
                                Some(icon_name),
                                display_name,
                                Some(&meta_txt),
                                false,
                            );
                            row.title.add_css_class("nd-user-content");
                            if let Some(ref sub) = row.subtitle {
                                sub.add_css_class("nd-tabular");
                                sub.add_css_class("nd-user-content");
                            }

                            if dev.is_virtual {
                                let virt_badge =
                                    gtk4::Label::new(Some(tr(loc, "虚拟设备", "Virtual")));
                                set_badge_state(
                                    &virt_badge,
                                    BadgeKind::Warn,
                                    tr(loc, "虚拟设备", "Virtual"),
                                );
                                virt_badge.set_valign(gtk4::Align::Center);
                                row.trailing.append(&virt_badge);
                            }

                            let cat_badge = gtk4::Label::new(Some(cat_label));
                            set_badge_state(&cat_badge, BadgeKind::Accent, cat_label);
                            cat_badge.set_valign(gtk4::Align::Center);

                            let bus_txt = input_bus_label(dev.bus, loc);
                            let bus_badge = gtk4::Label::new(Some(bus_txt));
                            set_badge_state(&bus_badge, BadgeKind::Neutral, bus_txt);
                            bus_badge.set_valign(gtk4::Align::Center);

                            row.trailing.append(&cat_badge);
                            row.trailing.append(&bus_badge);
                            list_done.append(&row.root);
                        }
                    }

                    if show_toast {
                        coord_done.toast(&b_txt);
                    }
                },
            );
        })
    };

    {
        let probe = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| probe(true));
    }
    trigger_probe(false);

    card
}
