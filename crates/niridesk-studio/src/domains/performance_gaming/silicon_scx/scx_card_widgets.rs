//! Widget tree builder for Card `"perf-scx-silicon"` (Sub-Tab 1 `"sched"`).
//!
//! - **Owns**: `SiliconCardWidgets`, `RefreshSlot`, and `build_scx_silicon_card`.
//! - **Does NOT own**: Live snapshot syncing / governor & EPP pill rebuilds (`snapshot_sync/`)
//!   or the GPU depth strip (`gpu_depth_strip.rs`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ScxSchedulerChoice, SystemOpsError, switch_scx_scheduler_via_polkit};

use super::formatters::{format_polkit_outcome_err, scx_full_tooltip, scx_pill_label, scx_short_label};
use super::snapshot_sync::{attach_silicon_refresh, sanitize_sysfs_display_token};
use crate::domains::{
    BadgeKind, DomainCoordinator, SegmentedControl, WeakSegmentedControl, build_list,
    build_list_row, build_section_card, build_segmented, make_pill_button, set_badge_state,
    set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type RefreshSlotWeak = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) struct SiliconCardWidgets {
    pub card: gtk4::Box,
    pub scx_badge: gtk4::Label,
    pub scx_service_badge: gtk4::Label,
    pub scx_ops_badge: gtk4::Label,
    pub btn_refresh: gtk4::Button,
    pub scx_seg: SegmentedControl<ScxSchedulerChoice>,
    pub scx_desc_lbl: gtk4::Label,
    pub scx_hint_row: gtk4::Box,
    pub scx_hint_lbl: gtk4::Label,
    pub scx_install_btn: gtk4::Button,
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
    pub busy_scx: Rc<Cell<bool>>,
    pub busy_cpu: Rc<Cell<bool>>,
    pub current_scx_choice: Rc<Cell<ScxSchedulerChoice>>,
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
            "sched_ext 内核调度与处理器硅基调控",
            "sched_ext Kernel Scheduler & CPU Silicon Control",
        ),
        Some(tr(
            loc,
            "实时切换 Linux sched_ext 调度器，并统一调节处理器调速策略、EPP 能效偏好与睿频开关。",
            "Switch live Linux sched_ext BPF schedulers and tune CPU scaling governor, EPP, and Turbo Boost via Polkit.",
        )),
    );

    let scx_badge = gtk4::Label::new(None);
    set_badge_state(&scx_badge, BadgeKind::Neutral, tr(loc, "探测中…", "Probing..."));
    let scx_ops_badge = gtk4::Label::new(None);
    scx_ops_badge.add_css_class("nd-badge");
    scx_ops_badge.add_css_class("nd-user-content");
    scx_ops_badge.set_visible(false);
    let scx_service_badge = gtk4::Label::new(None);
    set_badge_state(
        &scx_service_badge,
        BadgeKind::Neutral,
        tr(loc, "读取服务状态…", "Checking service..."),
    );
    let btn_refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    btn_refresh.set_tooltip_text(Some(tr(
        loc,
        "重新读取内核 sched_ext 状态与处理器调频参数",
        "Re-probe live sched_ext and CPU silicon parameters",
    )));
    actions.append(&scx_ops_badge);
    actions.append(&scx_service_badge);
    actions.append(&scx_badge);
    actions.append(&btn_refresh);

    // Unified single borderless `.nd-list` combining `sched_ext` segmented switcher and CPU
    // silicon controls (governor / EPP / Turbo Boost), eliminating nested `.nd-subcard` boxes.
    let silicon_list = build_list();

    // State slots shared by segmented callbacks and snapshot refresher
    let busy_scx = Rc::new(Cell::new(false));
    let busy_cpu = Rc::new(Cell::new(false));
    let current_scx_choice = Rc::new(Cell::new(ScxSchedulerChoice::DefaultEevdf));
    let turbo_syncing = Rc::new(Cell::new(false));
    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let refresh_slot_weak = Rc::downgrade(&refresh_slot);
    let scx_seg_slot: Rc<RefCell<Option<WeakSegmentedControl<ScxSchedulerChoice>>>> =
        Rc::new(RefCell::new(None));

    // Row 1: `sched_ext` kernel scheduler segmented switcher + 1-line live description
    let scx_row = build_list_row(
        None,
        tr(loc, "sched_ext 内核调度器", "sched_ext Scheduler"),
        Some(ScxSchedulerChoice::DefaultEevdf.desc(loc.is_zh())),
        false,
    );
    let scx_desc_lbl = scx_row
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));

    let scx_tips: Vec<String> = ScxSchedulerChoice::ALL
        .iter()
        .map(|&c| {
            if runtime.read_only_mode {
                tr(loc, "只读预览模式", "Read-only preview").to_string()
            } else {
                scx_full_tooltip(c, loc)
            }
        })
        .collect();
    let scx_opts: Vec<(ScxSchedulerChoice, &str, Option<&str>)> = ScxSchedulerChoice::ALL
        .iter()
        .zip(scx_tips.iter())
        .map(|(&choice, tip)| (choice, scx_short_label(choice), Some(tip.as_str())))
        .collect();

    let scx_seg = {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let busy_s = Rc::clone(&busy_scx);
        let cur_scx = Rc::clone(&current_scx_choice);
        let seg_lock = Rc::clone(&scx_seg_slot);
        let badge_w = scx_badge.downgrade();
        let slot_w = refresh_slot_weak.clone();
        let card_weak = card.downgrade();

        build_segmented(&scx_opts, ScxSchedulerChoice::DefaultEevdf, move |target| {
            if rt_run.read_only_mode || busy_s.get() {
                if let Some(seg) = seg_lock.borrow().as_ref() {
                    seg.set_active(cur_scx.get());
                }
                return;
            }
            if cur_scx.get() == target {
                return;
            }
            let target_lbl = scx_pill_label(target, loc);
            let body_txt = match loc {
                UiLocale::ZhCn => format!(
                    "将通过 Polkit 管理员授权挂载并切换内核调度器至“{target_lbl}”（可随时切回默认 EEVDF）。是否继续？"
                ),
                UiLocale::EnUs => format!(
                    "Requests Polkit authorization to attach kernel scheduler \"{target_lbl}\" (reversible back to EEVDF anytime). Continue?"
                ),
            };
            let rt_inner = rt_run.clone();
            let coord_fin = coord_run.clone();
            let busy_fin = Rc::clone(&busy_s);
            let seg_inner = Rc::clone(&seg_lock);
            let seg_cancel = Rc::clone(&seg_lock);
            let cur_cancel = Rc::clone(&cur_scx);
            let badge_fin = badge_w.clone();
            let slot_fin = slot_w.clone();
            let parent_w = card_weak.upgrade();

            crate::domains::performance_gaming::confirm_suggested(
                parent_w.as_ref(),
                tr(loc, "切换 sched_ext 内核调度器？", "Switch sched_ext Scheduler?"),
                &body_txt,
                tr(loc, "授权切换", "Authorize & Switch"),
                loc,
                move || {
                    busy_fin.set(true);
                    if let Some(seg) = seg_inner.borrow().as_ref() {
                        seg.set_sensitive(false);
                    }
                    if let Some(badge_fin) = badge_fin.upgrade() {
                        set_badge_state(
                            &badge_fin,
                            BadgeKind::Neutral,
                            tr(loc, "正在挂载调度器…", "Attaching scheduler..."),
                        );
                    }
                    let badge_done_w = badge_fin.clone();
                    let busy_done = Rc::clone(&busy_fin);
                    let coord_done = coord_fin.clone();
                    let slot_done = slot_fin.clone();

                    coord_fin.spawn_scoped(
                        &rt_inner,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                switch_scx_scheduler_via_polkit(target)
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            busy_done.set(false);
                            match res {
                                Ok(()) => {
                                    let label = scx_pill_label(target, loc);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("已切换内核调度器：{label}"),
                                        UiLocale::EnUs => {
                                            format!("Switched kernel scheduler: {label}")
                                        }
                                    };
                                    coord_done.toast(&msg);
                                }
                                Err(ref err) => {
                                    if let Some(badge_done) = badge_done_w.upgrade() {
                                        set_badge_state(
                                            &badge_done,
                                            BadgeKind::Err,
                                            tr(loc, "切换失败", "Failed"),
                                        );
                                    }
                                    let msg = format_polkit_outcome_err(
                                        err,
                                        "已取消 Polkit 授权，内核调度器未变更。",
                                        "Polkit authentication cancelled; scheduler unchanged.",
                                        "切换 sched_ext 调度器失败",
                                        "Failed switching sched_ext scheduler",
                                        loc,
                                    );
                                    coord_done.toast(&msg);
                                }
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f();
                            }
                        },
                    );
                },
                move || {
                    if let Some(seg) = seg_cancel.borrow().as_ref() {
                        seg.set_active(cur_cancel.get());
                    }
                },
            );
        })
    };
    scx_seg.container.add_css_class("nd-tabular");
    if runtime.read_only_mode {
        scx_seg.set_sensitive(false);
    }
    *scx_seg_slot.borrow_mut() = Some(scx_seg.downgrade());
    scx_row.trailing.append(&scx_seg.container);
    silicon_list.append(&scx_row.root);

    let scx_hint_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    scx_hint_row.add_css_class("nd-row");
    scx_hint_row.set_visible(false);
    let scx_hint_lbl = gtk4::Label::new(None);
    scx_hint_lbl.add_css_class("nd-caption");
    scx_hint_lbl.set_halign(gtk4::Align::Start);
    scx_hint_lbl.set_xalign(0.0);
    scx_hint_lbl.set_hexpand(true);
    scx_hint_lbl.set_wrap(true);
    let scx_install_btn = make_pill_button(tr(loc, "前往商店安装", "Install scx-scheds"), false);
    scx_install_btn.set_valign(gtk4::Align::Center);
    scx_install_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到软件精选商店一键安装 scx-scheds 调度器合集",
        "Open App Store to install scx-scheds with 1 click",
    )));
    {
        let coord_scx = coord.clone();
        scx_install_btn.connect_clicked(move |_| {
            coord_scx.navigate_to(niridesk_ipc::StudioTab::PackagesSecurity, "pkg-app-store");
        });
    }
    scx_hint_row.append(&scx_hint_lbl);
    scx_hint_row.append(&scx_install_btn);
    silicon_list.append(&scx_hint_row);

    // Row 2: Processor & Scaling Driver telemetry row
    let cpu_info_row = build_list_row(
        None,
        tr(loc, "处理器与调频驱动", "Processor & Scaling Driver"),
        Some(if initial.cpu_topology.model_name.trim().is_empty() {
            "—"
        } else {
            initial.cpu_topology.model_name.trim()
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
    turbo_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        turbo_row.title.upcast_ref(),
    ])]);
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
        scx_service_badge,
        scx_ops_badge,
        btn_refresh,
        scx_seg,
        scx_desc_lbl,
        scx_hint_row,
        scx_hint_lbl,
        scx_install_btn,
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
        busy_scx,
        busy_cpu,
        current_scx_choice,
        turbo_syncing,
        refresh_slot,
        refresh_slot_weak,
        init_cpu_model: sanitize_sysfs_display_token(&initial.cpu_topology.model_name),
    };
    attach_silicon_refresh(runtime, coord, widgets, loc);

    card
}
