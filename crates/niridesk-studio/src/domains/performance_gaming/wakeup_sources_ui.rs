//! The existing wakeup card shares exact-connection USB policy review
//! with the power card. ACPI is inspected separately and never toggled.

use super::hwmon_usb_power::usb_section;
use crate::{
    domains::{DomainCoordinator, build_section_card},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(in crate::domains::performance_gaming) fn build_wakeup_sources_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, _, body) = build_section_card(
        tr(loc, "USB 与 ACPI 睡眠唤醒源", "USB and ACPI wakeup sources"),
        Some(tr(
            loc,
            "单独管理当前 USB 连接的唤醒权限。ACPI 记录仅供查看，不修改启动规则。",
            "Control wake for a single USB connection. ACPI records are read only. Boot rules remain unchanged.",
        )),
    );
    body.append(&usb_section::build_wakeup(runtime, coord, loc));
    card
}
