//! Kernel battery attributes may wake HID devices. List names only on
//! demand and ask before each reading. The same pinned directory remains
//! bound throughout. Invalidate pending dialogs and workers on page leave.

use crate::domains::{DomainCoordinator, clear_box_children, confirm_action, make_pill_button};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::wireless_battery::{
    KernelBatteryTarget, WirelessBatteryDevice, WirelessChargingState, list_kernel_battery_targets,
};
use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

fn hint(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "还缺少设备？可查看内核提供的其他电池接口。确认读取时可能短暂唤醒该设备。",
        "Missing a device? Find other battery interfaces. Confirming a reading may briefly wake that device.",
    )
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_hexpand(true);
    label.set_wrap(true);
    label.set_xalign(0.0);
    label.add_css_class("nd-caption");
    label
}

fn reading_text(reading: Option<WirelessBatteryDevice>, loc: UiLocale) -> String {
    let Some(reading) = reading else {
        return tr(
            loc,
            "电量不可用或设备已变化。请重新查找。",
            "Reading unavailable or device changed. Search again.",
        )
        .into();
    };
    let value = if let Some(percent) = reading.percent {
        format!("{percent}%")
    } else {
        reading
            .level
            .map(|level| {
                let (zh, en) = level.labels();
                tr(loc, zh, en)
            })
            .unwrap_or_else(|| tr(loc, "电量未知", "Unknown"))
            .to_string()
    };
    let suffix = if reading.charging_state == WirelessChargingState::Charging {
        tr(loc, " · 充电中", " · Charging")
    } else {
        ""
    };
    format!("{} {value}{suffix}", tr(loc, "本次读取", "Last reading"))
}

struct Panel {
    coord: DomainCoordinator,
    rt: StudioRuntime,
    loc: UiLocale,
    version: Arc<AtomicU64>,
    list: glib::WeakRef<gtk4::Box>,
    status: glib::WeakRef<gtk4::Label>,
    find: glib::WeakRef<gtk4::Button>,
}

impl Panel {
    fn invalidate(&self) -> u64 {
        self.version.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }

    fn reset(&self) {
        self.invalidate();
        if let Some(list) = self.list.upgrade() {
            clear_box_children(&list);
        }
        if let Some(status) = self.status.upgrade() {
            status.set_text(hint(self.loc));
        }
        if let Some(find) = self.find.upgrade() {
            find.set_sensitive(true);
        }
    }

    fn search(self: &Rc<Self>, button: &gtk4::Button) {
        if self.rt.read_only_mode || !button.is_mapped() || !button.is_sensitive() {
            return;
        }
        self.reset();
        button.set_sensitive(false);
        if let Some(status) = self.status.upgrade() {
            status.set_text(tr(self.loc, "正在查找设备…", "Finding devices…"));
        }
        let id = self.version.load(Ordering::Acquire);
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async {
                tokio::task::spawn_blocking(list_kernel_battery_targets)
                    .await
                    .ok()
                    .and_then(Result::ok)
            },
            move |result| {
                let Some(panel) = weak.upgrade() else { return };
                if panel.version.load(Ordering::Acquire) != id {
                    return;
                }
                let (Some(button), Some(status), Some(list)) = (
                    panel.find.upgrade(),
                    panel.status.upgrade(),
                    panel.list.upgrade(),
                ) else {
                    return;
                };
                button.set_sensitive(true);
                let Some(targets) = result else {
                    status.set_text(tr(
                        panel.loc,
                        "无法获取设备列表。",
                        "Device list unavailable.",
                    ));
                    return;
                };
                if targets.is_empty() {
                    status.set_text(tr(
                        panel.loc,
                        "没有找到支持的外设电池接口。",
                        "No supported peripheral battery interfaces found.",
                    ));
                } else {
                    status.set_text(hint(panel.loc));
                    for target in targets {
                        panel.add_row(&list, target, id);
                    }
                }
            },
        );
    }

    fn add_row(self: &Rc<Self>, list: &gtk4::Box, target: KernelBatteryTarget, id: u64) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        let labels = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let name = gtk4::Label::new(Some(target.label()));
        name.set_xalign(0.0);
        name.set_hexpand(true);
        name.set_max_width_chars(32);
        name.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        name.add_css_class("nd-user-content");
        name.set_tooltip_text(Some(target.label()));
        labels.append(&name);
        let result = caption(tr(self.loc, "尚未读取", "Not read yet"));
        labels.append(&result);
        let button = make_pill_button(tr(self.loc, "读取", "Read"), false);
        row.append(&labels);
        row.append(&button);
        list.append(&row);
        let weak = Rc::downgrade(self);
        let result = result.downgrade();
        button.connect_clicked(move |button| {
            let Some(panel) = weak.upgrade() else { return };
            if !button.is_mapped() || !button.is_sensitive() || panel.version.load(Ordering::Acquire) != id { return }
            let pending = weak.clone();
            let target = target.clone();
            let button_weak = button.downgrade();
            let result = result.clone();
            let loc = panel.loc;
            let body = format!("{}\n\n{}", target.label(), tr(loc,
                "仅查询这个接口一次，可能短暂唤醒外设。不会更改设置。",
                "Query only this interface once. This may briefly wake the device. No settings will change."));
            confirm_action(Some(button), tr(loc, "读取外设电量？", "Read device battery?"), &body,
                tr(loc, "读取", "Read"), move || {
                    let (Some(panel), Some(button)) = (pending.upgrade(), button_weak.upgrade()) else { return };
                    if panel.version.load(Ordering::Acquire) != id || !button.is_mapped() || !button.is_sensitive() || panel.rt.read_only_mode { return }
                    button.set_sensitive(false);
                    if let Some(label) = result.upgrade() { label.set_text(tr(loc, "正在读取…", "Reading…")); }
                    let valid = panel.version.clone();
                    panel.coord.spawn_scoped(&panel.rt, async move {
                        tokio::task::spawn_blocking(move || {
                            if valid.load(Ordering::Acquire) != id { return None }
                            target.read_confirmed()
                        }).await.ok().flatten()
                    }, move |reading| {
                        let Some(panel) = pending.upgrade() else { return };
                        if panel.version.load(Ordering::Acquire) != id { return }
                        if let Some(button) = button_weak.upgrade() { button.set_sensitive(true); }
                        if let Some(label) = result.upgrade() { label.set_text(&reading_text(reading, loc)); }
                    })
                })
        });
    }
}

pub(super) fn bind(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    container: &gtk4::Box,
    loc: UiLocale,
) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    let status = caption(hint(loc));
    let find = make_pill_button(tr(loc, "查找其他设备", "Find devices"), false);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    row.append(&status);
    row.append(&find);
    container.append(&row);
    container.append(&list);
    if rt.read_only_mode {
        status.set_text(tr(
            loc,
            "只读预览中不会向设备发送查询。",
            "Read-only preview sends no device queries.",
        ));
        find.set_sensitive(false);
        return;
    }
    let panel = Rc::new(Panel {
        coord: coord.clone(),
        rt: rt.clone(),
        loc,
        version: Arc::new(AtomicU64::new(0)),
        list: list.downgrade(),
        status: status.downgrade(),
        find: find.downgrade(),
    });
    let weak = Rc::downgrade(&panel);
    container.connect_unmap(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.reset();
        }
    });
    find.connect_clicked(move |button| panel.search(button));
}
