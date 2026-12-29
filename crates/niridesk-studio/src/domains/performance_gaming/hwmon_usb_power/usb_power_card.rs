//! Existing perf-usb-power card. Each section owns its review, worker and
//! confirmation independently. Building or synchronizing the card must not
//! inspect USB devices, charge controllers, files or login services.

use crate::{
    domains::{DomainCoordinator, build_section_card},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;

use super::{battery_section, login_section, usb_section};

/// Build Card `"perf-usb-power"` for Sub-Tab 5 (`"power-usb"`).
pub fn build_usb_power_card(runtime: &StudioRuntime, coord: &DomainCoordinator) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let (card, _, body) = build_section_card(
        tr(
            loc,
            "USB 省电、电池限充与电源键策略",
            "USB power, battery limits and power buttons",
        ),
        Some(tr(
            loc,
            "单独检查当前 USB 连接的省电策略。电池限充、电源键和合盖设置分别管理。",
            "Review USB power for a single connection. Manage battery limits, power buttons and lid actions separately.",
        )),
    );

    body.append(&usb_section::build(runtime, coord, loc));
    body.append(&battery_section::build(runtime, coord, loc));
    body.append(&login_section::build(runtime, coord, loc));
    card
}
