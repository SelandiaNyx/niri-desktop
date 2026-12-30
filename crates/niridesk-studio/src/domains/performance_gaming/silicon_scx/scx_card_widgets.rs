//! Widget tree builder for Card `"perf-scx-silicon"` (Sub-Tab 1 `"sched"`).
//!
//! The header refresh is read-only. CPU and scheduler controls each own
//! their lifetimes, authorization guards and on-demand inspection.

use super::formatters::sanitize_sysfs_display_token;
use super::snapshot_sync::attach_silicon_refresh;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card, make_pill_button,
    set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;

pub(super) struct SiliconCardWidgets {
    pub card: gtk4::Box,
    pub scx_badge: gtk4::Label,
    pub scx_ops_badge: gtk4::Label,
    pub btn_refresh: gtk4::Button,
    pub cpu_freq_badge: gtk4::Label,
    pub cpu_driver_badge: gtk4::Label,
    pub cpu_model_val: gtk4::Label,
    pub init_cpu_model: String,
}

/// Build Card `"perf-scx-silicon"` for Sub-Tab 1 (`"sched"`).
pub fn build_scx_silicon_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "内核调度与处理器性能",
            "Kernel scheduler and CPU performance",
        ),
        Some(tr(
            loc,
            "查看内核调度状态、设置下次启动的调度预设，或调节处理器频率与能效。",
            "Check the live scheduler, review defaults for the next service start, or adjust CPU frequency and energy preferences.",
        )),
    );

    let scx_badge = gtk4::Label::new(None);
    set_badge_state(
        &scx_badge,
        BadgeKind::Neutral,
        tr(loc, "探测中…", "Probing..."),
    );
    let scx_ops_badge = gtk4::Label::new(None);
    scx_ops_badge.add_css_class("nd-badge");
    scx_ops_badge.add_css_class("nd-user-content");
    scx_ops_badge.set_visible(false);
    scx_ops_badge.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    scx_ops_badge.set_max_width_chars(14);
    let btn_refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    btn_refresh.set_tooltip_text(Some(tr(
        loc,
        "重新读取内核 sched_ext 状态与处理器调频参数",
        "Re-probe live sched_ext and CPU silicon parameters",
    )));
    actions.append(&scx_ops_badge);
    actions.append(&scx_badge);
    actions.append(&btn_refresh);

    let silicon_list = build_list();
    silicon_list.append(&super::scx_policy::build(runtime, coord, loc));

    // Row 2: Processor & Scaling Driver telemetry row
    let init_cpu_model = sanitize_sysfs_display_token(&initial.cpu_topology.model_name);
    let cpu_info_row = build_list_row(
        None,
        tr(loc, "处理器与调频驱动", "Processor & Scaling Driver"),
        Some(if init_cpu_model.is_empty() {
            "—"
        } else {
            init_cpu_model.as_str()
        }),
        false,
    );
    let cpu_model_val = cpu_info_row
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));
    cpu_model_val.add_css_class("nd-user-content");

    let cpu_freq_badge = gtk4::Label::new(Some("—"));
    cpu_freq_badge.add_css_class("nd-badge");
    cpu_freq_badge.add_css_class("nd-tabular");
    cpu_freq_badge.add_css_class("nd-user-content");

    let cpu_driver_badge = gtk4::Label::new(Some("—"));
    cpu_driver_badge.add_css_class("nd-badge");
    cpu_driver_badge.add_css_class("nd-user-content");

    cpu_info_row.trailing.append(&cpu_freq_badge);
    cpu_info_row.trailing.append(&cpu_driver_badge);
    silicon_list.append(&cpu_info_row.root);

    silicon_list.append(&super::cpu::build(runtime, coord, loc));
    body.append(&silicon_list);

    let widgets = SiliconCardWidgets {
        card: card.clone(),
        scx_badge,
        scx_ops_badge,
        btn_refresh,
        cpu_freq_badge,
        cpu_driver_badge,
        cpu_model_val,
        init_cpu_model,
    };
    attach_silicon_refresh(runtime, coord, widgets, loc);

    card
}
