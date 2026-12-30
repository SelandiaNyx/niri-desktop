//! Each query covers one disk. Refresh invalidates pending confirmations
//! and results. Weak rows never keep a hidden or replaced card alive.
//! No serial numbers, global SMART scans or unreviewed disk wake-ups.

use super::*;
use libadwaita::prelude::*;
use niridesk_sys::timers_smart::{DriveQuery, DriveQueryError};
use std::cell::{Cell, RefCell};
type Device = BlockDeviceHealthInfo;

fn details(row: &Device, loc: UiLocale) -> String {
    let mut parts = vec![
        row.dev_path.clone(),
        drive_media_badge(row.media_kind, loc).to_owned(),
    ];
    if row.size_bytes > 0 {
        parts.push(format_bytes_compact(row.size_bytes));
    }
    if let Some(temp) = row.temp_c.filter(|t| t.is_finite()) {
        parts.push(if row.media_kind == DriveMediaKind::NvmeSsd {
            format_nvme_temp_pill(temp)
        } else {
            format!("{temp:.0}°C")
        });
    }
    if let Some(wear) = row.nvme_wear_percent_used {
        parts.push(format!("{} {wear}%", tr(loc, "已用寿命", "Wear")));
    }
    if let Some(spare) = row.nvme_available_spare_percent {
        parts.push(format!("{} {spare}%", tr(loc, "备用空间", "Spare")));
    }
    if let Some(hours) = row.power_on_hours {
        parts.push(match loc {
            UiLocale::ZhCn => format!("通电 {hours} 小时"),
            UiLocale::EnUs => format!("{hours} hours on"),
        });
    }
    if let Some(errors) = row.media_errors {
        parts.push(format!("{} {errors}", tr(loc, "介质错误", "Media errors")));
    }
    if let Some(link) = format_sensor_tooltip(
        &row.transport.to_ascii_uppercase(),
        row.pcie_link_speed.as_deref().unwrap_or(""),
    ) {
        parts.push(link);
    }
    if let Some(rev) = &row.firmware_rev {
        parts.push(format!("{} {rev}", tr(loc, "固件", "Firmware")));
    }
    parts.join(" · ")
}

fn confirm(row: &Device, loc: UiLocale) -> libadwaita::AlertDialog {
    let dialog=libadwaita::AlertDialog::builder()
        .heading(tr(loc,"读取这块磁盘的健康状态？","Check this drive?"))
        .body(tr(loc,
            "读取温度和健康记录可能会唤醒这块磁盘，增加耗电。仅查询一次，不运行磁盘自检，也不申请管理员权限。",
            "Reading the temperature and health log can wake this drive and use more power. This one-time check runs no self-test and requests no administrator access."))
        .build();
    let title = gtk4::Label::new(Some(&format!("{} · {}", row.dev_path, row.model)));
    title.add_css_class("nd-user-content");
    title.set_wrap(true);
    title.set_wrap_mode(pango::WrapMode::Char);
    title.set_max_width_chars(38);
    dialog.set_extra_child(Some(&title));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("check", tr(loc, "检查此盘", "Check drive"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

fn status(pill: &gtk4::Label, dev: &Device, loc: UiLocale) {
    let (kind, label, tip) = smart_status_badge_spec(dev.smart_status, loc);
    set_badge_state(pill, kind, label);
    pill.set_tooltip_text(Some(tip));
}

pub(super) struct Panel {
    pub runtime: StudioRuntime,
    pub coord: DomainCoordinator,
    pub current: Rc<Cell<u64>>,
    pub ticket: u64,
    pub badge: glib::WeakRef<gtk4::Label>,
    pub entries: usize,
    pub loc: UiLocale,
}

struct State {
    panel: Panel,
    devices: RefCell<Vec<Device>>,
}

struct Row {
    index: usize,
    button: glib::WeakRef<gtk4::Button>,
    subtitle: glib::WeakRef<gtk4::Label>,
    pill: glib::WeakRef<gtk4::Label>,
}

impl State {
    fn current(&self) -> bool {
        self.panel.ticket == self.panel.current.get()
    }

    fn done(&self, row: &Row, result: Result<Device, DriveQueryError>) {
        if !self.current() {
            return;
        }
        let (Some(button), Some(subtitle), Some(pill)) = (
            row.button.upgrade(),
            row.subtitle.upgrade(),
            row.pill.upgrade(),
        ) else {
            return;
        };
        let loc = self.panel.loc;
        let mut devices = self.devices.borrow_mut();
        let Some(device) = devices.get_mut(row.index) else {
            return;
        };
        match result {
            Ok(data) if device.name == data.name => {
                *device = data;
                let note = details(device, loc);
                subtitle.set_text(&note);
                subtitle.set_tooltip_text(Some(&note));
                status(&pill, device, loc);
                button.set_sensitive(true);
            }
            _ => {
                // Never retain old health information after a device
                // replacement. A new explicit refresh is required.
                device.smart_status = SmartHealthStatus::Incomplete;
                let note = tr(
                    loc,
                    "设备可能已更换，请刷新列表后重新选择。",
                    "The drive may have changed. Refresh and select it again.",
                );
                set_badge_state(&pill, BadgeKind::Warn, tr(loc, "需刷新", "Refresh needed"));
                pill.set_tooltip_text(Some(note));
                subtitle.set_text(note);
                subtitle.set_tooltip_text(Some(note));
            }
        }
        if let Some(badge) = self.panel.badge.upgrade() {
            set_badge_state(
                &badge,
                smart_report_summary_badge_kind(&devices),
                &format_smart_fstab_summary(devices.len(), self.panel.entries, loc),
            );
        }
    }

    fn wire(self: &Rc<Self>, button: &gtk4::Button, row: Rc<Row>, query: DriveQuery) {
        let state = Rc::clone(self);
        button.connect_clicked(move |btn| {
            if !state.current()
                || state.panel.runtime.read_only_mode
                || !btn.is_sensitive()
                || !btn.is_mapped()
            {
                return;
            }
            let Some(window) = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok()) else {
                return;
            };
            let loc = state.panel.loc;
            let dialog = {
                let devices = state.devices.borrow();
                let Some(d) = devices.get(row.index) else {
                    return;
                };
                confirm(d, loc)
            };
            btn.set_sensitive(false);
            let query = query.clone();
            let state = Rc::clone(&state);
            let row = Rc::clone(&row);
            dialog.choose(
                Some(&window),
                gtk4::gio::Cancellable::NONE,
                move |response| {
                    let Some(btn) = row.button.upgrade() else {
                        return;
                    };
                    if !state.current() {
                        return;
                    }
                    if response != "check" || !btn.is_mapped() || state.panel.runtime.read_only_mode
                    {
                        btn.set_sensitive(true);
                        return;
                    }
                    if let Some(pill) = row.pill.upgrade() {
                        set_badge_state(&pill, BadgeKind::Neutral, tr(loc, "读取中…", "Reading…"));
                        pill.set_tooltip_text(None);
                    }
                    let finish = Rc::clone(&state);
                    state.panel.coord.spawn_scoped(
                        &state.panel.runtime,
                        query.read(),
                        move |result| {
                            finish.done(&row, result);
                        },
                    );
                },
            );
        });
    }
}

fn render(
    list: &gtk4::Box,
    device: &Device,
    index: usize,
    loc: UiLocale,
    enabled: bool,
) -> Option<(gtk4::Button, Rc<Row>)> {
    let row = build_list_row(
        Some("drive-harddisk-symbolic"),
        &device.model,
        Some(&details(device, loc)),
        false,
    );
    row.title.add_css_class("nd-user-content");
    let subtitle = row.subtitle?;
    subtitle.add_css_class("nd-user-content");
    let pill = gtk4::Label::new(None);
    status(&pill, device, loc);
    row.trailing.append(&pill);
    let button = gtk4::Button::with_label(tr(loc, "检查此盘", "Check drive"));
    button.add_css_class("nd-pill-btn");
    set_pointer(&button);
    button.set_sensitive(enabled);
    if !enabled {
        button.set_tooltip_text(Some(tr(
            loc,
            "当前为预览模式或无法确认磁盘身份。",
            "Preview mode or drive identity unavailable.",
        )));
    }
    row.trailing.append(&button);
    list.append(&row.root);
    let binding = Rc::new(Row {
        index,
        button: button.downgrade(),
        subtitle: subtitle.downgrade(),
        pill: pill.downgrade(),
    });
    Some((button, binding))
}

pub(super) fn populate(container: &gtk4::Box, report: BlockHealthReport, panel: Panel) {
    clear_box_children(container);
    let loc = panel.loc;
    if report.devices.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            loc,
            "未找到可读取的磁盘。",
            "No accessible drives found.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }
    let list = build_list();
    let state = Rc::new(State {
        devices: RefCell::new(report.devices.clone()),
        panel,
    });
    for (index, device) in report.devices.iter().enumerate() {
        let query = report.query(device);
        let enabled = query.is_some() && !state.panel.runtime.read_only_mode;
        if let Some((button, binding)) = render(&list, device, index, loc, enabled)
            && let Some(query) = query
            && enabled
        {
            state.wire(&button, binding, query);
        }
    }
    container.append(&list);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Device {
        Device {
            name: "sda".into(),
            dev_path: "/dev/sda".into(),
            model: "Drive ".repeat(128),
            serial: Some("private-serial".into()),
            firmware_rev: Some("3.2".into()),
            transport: "usb".into(),
            media_kind: DriveMediaKind::Hdd,
            rotational: true,
            size_bytes: u64::MAX,
            temp_c: Some(40.0),
            temp_crit_c: Some(80.0),
            nvme_wear_percent_used: Some(94),
            nvme_available_spare_percent: Some(6),
            power_on_hours: Some(u64::MAX),
            media_errors: Some(19),
            pcie_link_speed: None,
            nvme_state: None,
            smart_status: SmartHealthStatus::Warning,
            smart_detail: Some("private-message".into()),
        }
    }

    #[test]
    fn health_query_is_one_drive_default_cancel_and_does_not_disclose_unneeded_fields() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let row = fixture();
                let list = build_list();
                let (button, binding) = render(&list, &row, 0, loc, false).unwrap();
                assert!(!button.is_sensitive());
                let note = details(&row, loc);
                assert!(!note.contains("private"));
                assert!(note.contains("94%") && note.contains("40°C"));
                let dialog = confirm(&row, loc);
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response().as_str(), "cancel");
                let target = dialog
                    .extra_child()
                    .unwrap()
                    .downcast::<gtk4::Label>()
                    .unwrap();
                assert!(target.has_css_class("nd-user-content"));
                assert!(target.text().contains("/dev/sda"));
                assert!(!target.text().contains("private"));
                assert!(dialog.body().contains(tr(loc, "唤醒", "wake")));
                let width = list.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(width <= 728);
                eprintln!("SMART_GTK_COMPLETED {loc:?} min={width}");
                drop(button);
                clear_box_children(&list);
                assert!(binding.button.upgrade().is_none());
            }
        });
    }
}
