//! The existing "services-timers" card. Scheduling remains local to this module.
//! State, search, pagination, confirmation, readback and undo are shared with
//! service and package views so a timer cannot bypass their authorization checks.

mod formatters;
mod rows;
#[cfg(test)]
mod tests;

use super::{LogJumpFn, systemd_units::attach_timers};
use crate::domains::{DomainCoordinator, build_section_card};
use crate::runtime::StudioRuntime;
pub(super) use formatters::format_timer_count_badge;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
pub(super) use rows::append_schedule;

pub(super) fn build_timers_panel_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    jump_to_unit_logs: &LogJumpFn,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "systemd 定时任务与计划调度",
            "Systemd Timers & Scheduled Tasks",
        ),
        Some(tr(
            loc,
            "启停控制当前排程，自启控制下次启动。立即执行前会核实关联服务。",
            "Start or stop the current schedule. Control startup separately. Run now verifies the activated service first.",
        )),
    );
    attach_timers(runtime, coord, loc, jump_to_unit_logs, &actions, &body);
    card
}
