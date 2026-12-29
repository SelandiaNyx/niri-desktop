//! Localized firmware status and peripheral authorization rows. Keep masked
//! device IDs and hardware labels in plain-text user-content controls.
//! Unknown or incomplete queries never become "up to date" or "trusted".

use super::*;
use crate::domains::{
    BadgeKind, build_empty_state, build_list_row, clear_box_children, set_badge_state,
};
use niridesk_sys::os_convergence::{FirmwareDeviceInfo, FirmwareService as State};

pub(super) fn summary(status: &FwupdStatus, loc: UiLocale) -> String {
    let total = status.devices.len();
    if status.service == State::Ready {
        if status.truncated {
            return tr(
                loc,
                "清单不完整 · 更新未知",
                "Partial list · updates unknown",
            )
            .into();
        }
        return match (loc, status.updates_count) {
            (UiLocale::ZhCn, Some(n)) => format!("{total} 台设备 · {n} 台可升级"),
            (UiLocale::EnUs, Some(n)) => format!("{total} devices · {n} with upgrades"),
            (UiLocale::ZhCn, None) => format!("{total} 台设备 · 更新未知"),
            (UiLocale::EnUs, None) => format!("{total} devices · updates unknown"),
        };
    }
    tr(
        loc,
        match status.service {
            State::Running => "服务运行中 · 未查询",
            State::Stopped => "服务未运行 · 未查询",
            State::NotActivatable => "未发现可用服务",
            State::Changed => "服务已更换",
            State::QueryFailed => "查询失败",
            State::TimedOut => "查询超时",
            _ => "服务状态未知",
        },
        match status.service {
            State::Running => "Running · not checked",
            State::Stopped => "Stopped · not checked",
            State::NotActivatable => "No service available",
            State::Changed => "Service changed",
            State::QueryFailed => "Query failed",
            State::TimedOut => "Query timed out",
            _ => "Service status unknown",
        },
    )
    .into()
}

fn page<T: 'static>(
    list: &gtk4::Box,
    rows: Rc<Vec<T>>,
    start: usize,
    loc: UiLocale,
    draw: fn(&T, UiLocale) -> gtk4::Widget,
) {
    let end = start.saturating_add(24).min(rows.len());
    for row in &rows[start..end] {
        list.append(&draw(row, loc));
    }
    if end < rows.len() {
        let more = make_pill_button(tr(loc, "加载更多", "Show more"), false);
        list.append(&more);
        let weak = list.downgrade();
        more.connect_clicked(move |button| {
            if let Some(list) = weak.upgrade()
                && button.parent().as_ref() == Some(list.upcast_ref())
            {
                list.remove(button);
                page(&list, rows.clone(), end, loc, draw);
            }
        });
    }
}

fn row(icon: &str, name: &str, details: &[&str], kind: BadgeKind, label: &str) -> gtk4::Widget {
    let text = details
        .iter()
        .copied()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let row = build_list_row(
        Some(icon),
        name,
        (!text.is_empty()).then_some(text.as_str()),
        false,
    );
    row.title.add_css_class("nd-user-content");
    if let Some(sub) = row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    badge.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    badge.set_max_width_chars(20);
    set_badge_state(&badge, kind, label);
    badge.add_css_class("nd-user-content");
    row.trailing.append(&badge);
    row.root
}

fn firmware(device: &FirmwareDeviceInfo, loc: UiLocale) -> gtk4::Widget {
    let (kind, label) = match (&device.update_version, device.upgrade_known) {
        (Some(version), true) => (BadgeKind::Warn, version.as_str()),
        (None, true) => (
            BadgeKind::Neutral,
            tr(loc, "未列出升级", "No upgrade listed"),
        ),
        _ => (BadgeKind::Neutral, tr(loc, "更新未知", "Updates unknown")),
    };
    row(
        "computer-symbolic",
        &device.name,
        &[&device.vendor, &device.version, &device.summary],
        kind,
        label,
    )
}

fn device(device: &BusTrustDevice, loc: UiLocale) -> gtk4::Widget {
    let (kind, label) = match device.authorized {
        Some(true) => (BadgeKind::Ok, tr(loc, "已授权", "Authorized")),
        Some(false) => (BadgeKind::Warn, tr(loc, "未授权", "Not authorized")),
        None => (BadgeKind::Neutral, tr(loc, "授权未知", "Unknown")),
    };
    row(
        "drive-removable-media-usb-symbolic",
        &device.name,
        &[&device.bus, &device.vendor, &device.id_tag],
        kind,
        label,
    )
}

pub(super) fn firmware_list(
    list: &gtk4::Box,
    value: &gtk4::Label,
    status: FwupdStatus,
    loc: UiLocale,
) {
    clear_box_children(list);
    let label = summary(&status, loc);
    value.set_text(&label);
    if status.devices.is_empty() {
        let detail = match status.service {
            State::NotActivatable => tr(
                loc,
                "未发现可按需启动的本机固件服务。外设检查仍可使用。",
                "No activatable local firmware service was found. Peripheral checks are still available.",
            ),
            State::Ready if !status.truncated => tr(
                loc,
                "服务没有报告设备。",
                "The service reported no devices.",
            ),
            State::Stopped | State::Running => tr(
                loc,
                "选择查询更新后，才会读取设备与本机已有的固件目录。",
                "Choose Check updates to read devices and the local firmware catalog.",
            ),
            _ => tr(
                loc,
                "未能核实完整设备列表，请重新查询。",
                "The device list could not be verified. Check again.",
            ),
        };
        list.append(&build_empty_state("computer-symbolic", &label, detail));
    } else {
        page(list, Rc::new(status.devices), 0, loc, firmware);
    }
}

pub(super) fn peripherals(
    list: &gtk4::Box,
    value: &gtk4::Label,
    devices: Vec<BusTrustDevice>,
    loc: UiLocale,
) {
    clear_box_children(list);
    if devices.is_empty() {
        value.set_text(tr(loc, "没有可读设备", "No readable devices"));
        list.append(&build_empty_state(
            "drive-removable-media-usb-symbolic",
            tr(
                loc,
                "没有可读的外设授权记录",
                "No readable authorization records",
            ),
            tr(
                loc,
                "接入设备后可重新检查。",
                "Connect a device and check again.",
            ),
        ));
        return;
    }
    let allowed = devices
        .iter()
        .filter(|d| d.authorized == Some(true))
        .count();
    let unknown = devices.iter().filter(|d| d.authorized.is_none()).count();
    let count = devices.len();
    value.set_text(&match loc {
        UiLocale::ZhCn => format!("{allowed}/{count} 已授权 · {unknown} 未知"),
        UiLocale::EnUs => format!("{allowed}/{count} authorized · {unknown} unknown"),
    });
    page(list, Rc::new(devices), 0, loc, device);
}
