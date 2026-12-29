//! Native rows for independently reviewed USB settings and passive ACPI
//! records. Names are descriptive. Never pass them to the action handler.

use super::{
    AcpiWakeupReport, Panel, Rc, Report, Source, build_list_row, copy, make_pill_button, tr,
};
use gtk4::prelude::*;
use niridesk_sys::hardware_control::usb_autosuspend::Legacy;

impl Panel {
    pub(super) fn usb_rows(self: &Rc<Self>, report: Report, notes: &mut Vec<&'static str>) {
        let Source::Usb(field) = self.source else {
            return;
        };
        let loc = self.loc;
        if report.partial {
            notes.push(tr(
                loc,
                "部分记录无法读取，列表可能不完整。",
                "Some records could not be read. The list may be incomplete.",
            ));
        } else if report.devices.is_empty() {
            notes.push(tr(
                loc,
                "未发现符合条件的外设。",
                "No eligible peripherals found.",
            ));
        }
        if !report.devices.is_empty() {
            notes.push(if self.rt.read_only_mode {
                tr(
                    loc,
                    "只读模式。显示上次检查结果。",
                    "Read-only mode. Showing the last check.",
                )
            } else {
                tr(
                    loc,
                    "显示上次检查结果。更改仅限当前连接。",
                    "Showing the last check. Changes apply only to the current connection.",
                )
            });
        }
        match report.legacy {
            Legacy::None => (),
            Legacy::Present => notes.push(tr(
                loc,
                "发现按型号匹配的旧持久规则，尚未核实是否生效。",
                "Legacy model-wide rules exist. Their effect is unverified.",
            )),
            Legacy::Unknown => notes.push(tr(
                loc,
                "无法核实旧持久规则。",
                "Legacy persistent rules could not be verified.",
            )),
        }
        for device in report.devices {
            let mut title = copy::address(&device);
            for part in [&device.manufacturer, &device.product] {
                if !part.is_empty() {
                    title.push_str(" · ");
                    title.push_str(part);
                }
            }
            let detail = copy::detail(loc, &device, field, self.rt.read_only_mode);
            let row = build_list_row(None, &title, Some(&detail), false);
            row.title.add_css_class("nd-user-content");
            if !self.rt.read_only_mode
                && let Ok(action) = &device.action
            {
                let action = action.clone();
                let label = copy::action(loc, action.value().opposite(), action.can_undo());
                let body = copy::confirm(loc, &device, action.value());
                let button = make_pill_button(label, false);
                let generation = self.generation.get();
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |btn| {
                    if let Some(panel) = weak.upgrade() {
                        panel.confirm(btn, action.clone(), generation, label, &body);
                    }
                });
                row.trailing.append(&button);
            }
            self.results.append(&row.root);
        }
    }

    pub(super) fn acpi_rows(&self, report: AcpiWakeupReport, notes: &mut Vec<&'static str>) {
        let loc = self.loc;
        if !report.available {
            notes.push(tr(
                loc,
                "无法读取 ACPI 唤醒表。",
                "ACPI wake table unavailable.",
            ));
        } else if report.partial {
            notes.push(tr(
                loc,
                "部分记录缺失或状态未知。",
                "Some records are missing or have unknown states.",
            ));
        } else if report.entries.is_empty() {
            notes.push(tr(loc, "表中没有记录。", "The table has no entries."));
        }
        if !report.entries.is_empty() {
            notes.push(tr(
                loc,
                "上次检查的状态可能同时反映固件和关联设备。",
                "The last check may reflect both firmware and associated devices.",
            ));
        }
        match report.legacy {
            Legacy::None => (),
            Legacy::Present => notes.push(tr(
                loc,
                "检测到旧的开机翻转规则。该规则可能改变下次启动时的状态。",
                "A legacy boot toggle exists. It may change the state on a later boot.",
            )),
            Legacy::Unknown => notes.push(tr(
                loc,
                "无法核实旧的开机翻转规则。",
                "Legacy boot toggles could not be verified.",
            )),
        }
        for entry in report.entries {
            let mut title = format!("{} · {}", entry.device, entry.s_state);
            if !entry.sysfs_node.is_empty() {
                title.push_str(" · ");
                title.push_str(&entry.sysfs_node);
            }
            let status = match entry.enabled {
                Some(true) => tr(loc, "已启用", "Enabled"),
                Some(false) => tr(loc, "已禁用", "Disabled"),
                None => tr(loc, "状态未知", "State unknown"),
            };
            let row = build_list_row(None, &title, Some(status), false);
            row.title.add_css_class("nd-user-content");
            self.results.append(&row.root);
        }
    }
}
