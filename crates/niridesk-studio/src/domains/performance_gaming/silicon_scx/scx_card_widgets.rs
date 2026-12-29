//! Widget tree builder for Card `"perf-scx-silicon"` (Sub-Tab 1 `"sched"`).
//!
//! - **Owns**: `SiliconCardWidgets`, `RefreshSlot`, and `build_scx_silicon_card`.
//! - **Does NOT own**: Live snapshot syncing / governor & EPP pill rebuilds (`snapshot_sync/`)
//!   or the GPU depth strip (`gpu_depth_strip.rs`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::formatters::sanitize_sysfs_display_token;
use super::snapshot_sync::attach_silicon_refresh;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card, make_pill_button,
    set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;

pub(super) type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type RefreshSlotWeak = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) struct SiliconCardWidgets {
    pub card: gtk4::Box,
    pub scx_badge: gtk4::Label,
    pub scx_ops_badge: gtk4::Label,
    pub btn_refresh: gtk4::Button,
    pub cpu_freq_badge: gtk4::Label,
    pub cpu_driver_badge: gtk4::Label,
    pub cpu_model_val: gtk4::Label,
    pub gov_row: gtk4::Box,
    pub gov_flow: gtk4::FlowBox,
    pub epp_row: gtk4::Box,
    pub epp_flow: gtk4::FlowBox,
    pub epp_hint_row: gtk4::Box,
    pub turbo_state_lbl: gtk4::Label,
    pub turbo_switch: gtk4::Switch,
    pub cpu_fallback_row: gtk4::Box,
    pub cpu_fallback_lbl: gtk4::Label,
    pub busy_cpu: Rc<Cell<bool>>,
    pub turbo_syncing: Rc<Cell<bool>>,
    pub refresh_slot: RefreshSlot,
    pub refresh_slot_weak: RefreshSlotWeak,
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
    let busy_cpu = Rc::new(Cell::new(false));
    let turbo_syncing = Rc::new(Cell::new(false));
    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let refresh_slot_weak = Rc::downgrade(&refresh_slot);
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

    // Row 3: CPU Governor compact list row
    let gov_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    gov_row.add_css_class("nd-row");
    let gov_key = gtk4::Label::new(Some(tr(loc, "调频策略", "Governor")));
    gov_key.add_css_class("nd-row-title");
    gov_key.set_width_chars(12);
    gov_key.set_xalign(0.0);
    let gov_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    gov_row.append(&gov_key);
    gov_row.append(&gov_flow);
    silicon_list.append(&gov_row);

    // Row 4: CPU EPP Policy compact list row
    let epp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    epp_row.add_css_class("nd-row");
    let epp_key = gtk4::Label::new(Some(tr(loc, "EPP 能效", "EPP Policy")));
    epp_key.add_css_class("nd-row-title");
    epp_key.set_width_chars(12);
    epp_key.set_xalign(0.0);
    let epp_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    epp_row.append(&epp_key);
    epp_row.append(&epp_flow);
    epp_row.set_visible(false);
    silicon_list.append(&epp_row);

    let epp_hint_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    epp_hint_row.add_css_class("nd-row");
    epp_hint_row.set_visible(false);
    let epp_hint_lbl = gtk4::Label::new(Some(tr(
        loc,
        "当前性能优先调速器已自动锁定硬件最高性能；点选均衡或节能 EPP 档位将自动切回动态调频并生效。",
        "Performance governor locks hardware to peak EPP; picking a balanced or power-saving EPP switches to dynamic scaling automatically.",
    )));
    epp_hint_lbl.add_css_class("nd-caption");
    epp_hint_lbl.set_halign(gtk4::Align::Fill);
    epp_hint_lbl.set_hexpand(true);
    epp_hint_lbl.set_xalign(0.0);
    epp_hint_lbl.set_wrap(true);
    epp_hint_row.append(&epp_hint_lbl);
    silicon_list.append(&epp_hint_row);

    // Row 5: Turbo Boost compact list row
    let turbo_row = build_list_row(
        None,
        tr(loc, "睿频加速", "Turbo Boost"),
        Some(tr(
            loc,
            "正在检测处理器睿频接口…",
            "Probing processor turbo interface...",
        )),
        false,
    );
    let turbo_state_lbl = turbo_row
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));

    let turbo_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    turbo_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[turbo_row
        .title
        .upcast_ref()])]);
    set_pointer(&turbo_switch);
    if runtime.read_only_mode {
        turbo_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    turbo_row.trailing.append(&turbo_switch);
    silicon_list.append(&turbo_row.root);

    let cpu_fallback_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    cpu_fallback_row.add_css_class("nd-row");
    cpu_fallback_row.set_visible(false);
    let cpu_fallback_lbl = gtk4::Label::new(None);
    cpu_fallback_lbl.add_css_class("nd-caption");
    cpu_fallback_lbl.set_halign(gtk4::Align::Start);
    cpu_fallback_lbl.set_xalign(0.0);
    cpu_fallback_lbl.set_wrap(true);
    cpu_fallback_row.append(&cpu_fallback_lbl);
    silicon_list.append(&cpu_fallback_row);

    body.append(&silicon_list);

    let widgets = SiliconCardWidgets {
        card: card.clone(),
        scx_badge,
        scx_ops_badge,
        btn_refresh,
        cpu_freq_badge,
        cpu_driver_badge,
        cpu_model_val,
        gov_row,
        gov_flow,
        epp_row,
        epp_flow,
        epp_hint_row,
        turbo_state_lbl,
        turbo_switch,
        cpu_fallback_row,
        cpu_fallback_lbl,
        busy_cpu,
        turbo_syncing,
        refresh_slot,
        refresh_slot_weak,
        init_cpu_model,
    };
    attach_silicon_refresh(runtime, coord, widgets, loc);

    card
}
