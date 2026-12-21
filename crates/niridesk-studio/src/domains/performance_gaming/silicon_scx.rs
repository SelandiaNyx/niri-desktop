//! Domain 6 Submodule — Live `sched_ext` (`scx`) Kernel Scheduler Switcher, CPU Silicon
//! Governor / EPP / Turbo Boost Controls, and GPU PCIe / ReBAR / Vulkan / VA-API Depth Strip.
//!
//! - **What this file owns**:
//!   1. Card `"perf-scx-silicon"` (sub-tab `"sched"`):
//!      - Live `sched_ext` (`scx`) runtime probing & Polkit switching across `DefaultEevdf`,
//!        `ScxLavd`, `ScxBpfland`, `ScxRusty`, and `ScxFlash`, disabling uninstalled schedulers.
//!      - Live CPU silicon scaling driver, governor pills, EPP pills, frequency readouts, and
//!        Turbo Boost / CPB switch via Polkit with graceful degradation on unsupported CPUs/VMs.
//!   2. Compact **GPU Silicon & Acceleration Depth Strip** embedded inside `"perf-cockpit"`
//!      (sub-tab `"sensors"`): PCIe link (`GenX xY` vs max), ReBAR status, VRAM size, Vulkan
//!      ICDs, and VA-API drivers per discovered GPU.
//! - **Explicitly does NOT touch**: Never invokes blocking probes on the UI thread, never runs
//!   Polkit commands during initial rendering or `--self-test` (`read_only_mode`), and never
//!   hardcodes CPU topologies, PCI BDFs, or vendor drivers (Rule 1).
//! - **Fault-isolation & safety boundaries**: All async probes and Polkit mutations run inside
//!   `coord.spawn_scoped`; raw hardware/driver/PCI strings carry `"nd-user-content"` so strict
//!   single-language copy auditing validates all static UI prose cleanly.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuSiliconStatus, GpuHardwareDepthInfo, ScxRuntimeStatus, ScxSchedulerChoice, SystemOpsError,
    probe_cpu_silicon, probe_gpu_hardware_depth, probe_scx_runtime, set_cpu_epp_via_polkit,
    set_cpu_governor_via_polkit, set_cpu_turbo_via_polkit, switch_scx_scheduler_via_polkit,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, SegmentedControl, build_group_label, build_list, build_list_row,
    build_section_card, build_segmented, clear_box_children, configure_ellipsize, make_pill_button,
    set_badge_state, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

#[derive(Debug, Clone)]
struct SiliconSnapshot {
    scx: ScxRuntimeStatus,
    cpu: CpuSiliconStatus,
    scaling_driver: Option<String>,
}

/// Pure read-only lookup of the active `cpufreq` scaling driver (e.g. `intel_pstate`,
/// `amd-pstate-epp`, `acpi-cpufreq`) with graceful `None` fallback on VMs.
fn probe_cpu_scaling_driver_in(cpu_root: &Path) -> Option<String> {
    let candidates = [
        cpu_root.join("cpu0/cpufreq/scaling_driver"),
        cpu_root.join("cpufreq/policy0/scaling_driver"),
    ];
    for path in candidates {
        if let Ok(raw) = fs::read_to_string(path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn probe_silicon_snapshot() -> SiliconSnapshot {
    SiliconSnapshot {
        scx: probe_scx_runtime(),
        cpu: probe_cpu_silicon(),
        scaling_driver: probe_cpu_scaling_driver_in(Path::new("/sys/devices/system/cpu")),
    }
}

/// Pure single-language label for each of the 5 `sched_ext` / EEVDF segmented pill buttons.
pub fn scx_pill_label(choice: ScxSchedulerChoice, loc: UiLocale) -> &'static str {
    match choice {
        ScxSchedulerChoice::DefaultEevdf => tr(loc, "EEVDF (系统默认)", "EEVDF (Default)"),
        ScxSchedulerChoice::ScxLavd => tr(loc, "scx_lavd (游戏低延迟)", "scx_lavd (Gaming)"),
        ScxSchedulerChoice::ScxBpfland => tr(loc, "scx_bpfland (桌面响应)", "scx_bpfland (Desktop)"),
        ScxSchedulerChoice::ScxRusty => tr(loc, "scx_rusty (多核均衡)", "scx_rusty (Multi-Core)"),
        ScxSchedulerChoice::ScxFlash => tr(loc, "scx_flash (极速交互)", "scx_flash (Low Jitter)"),
    }
}

/// Compact human-readable badge text from a raw kernel `sched_ext` `ops` identifier such as
/// `"lavd_1.1.5_x86_64_unknown_linux_gnu"` -> `"scx_lavd 1.1.5"` (preserving full string in tooltip).
fn format_scx_ops_short(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = trimmed.split('_').collect();
    if parts.len() >= 2 && parts[1].chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let name = if parts[0].starts_with("scx") {
            parts[0].to_string()
        } else {
            format!("scx_{}", parts[0])
        };
        return format!("{name} {}", parts[1]);
    }
    trimmed.to_string()
}

/// Compact segmented-button label (`EEVDF` / `scx_lavd` / `scx_bpfland` / `scx_rusty` / `scx_flash`);
/// full description is shown in tooltips and the caption line below.
fn scx_short_label(choice: ScxSchedulerChoice) -> &'static str {
    match choice {
        ScxSchedulerChoice::DefaultEevdf => "EEVDF",
        ScxSchedulerChoice::ScxLavd => "scx_lavd",
        ScxSchedulerChoice::ScxBpfland => "scx_bpfland",
        ScxSchedulerChoice::ScxRusty => "scx_rusty",
        ScxSchedulerChoice::ScxFlash => "scx_flash",
    }
}

fn scx_full_tooltip(choice: ScxSchedulerChoice, loc: UiLocale) -> String {
    format!("{} — {}", scx_pill_label(choice, loc), choice.desc(loc.is_zh()))
}

/// Pure single-language display label for common Linux `cpufreq` governors.
/// When `has_epp` is true (modern Intel/AMD HWP/EPP active scaling), `powersave` is actually full
/// dynamic frequency scaling governed by EPP, so we label it `"动态调频"` / `"Dynamic (Powersave)"`.
/// Unknown driver-specific governor strings return `None` so the caller renders the raw token
/// tagged with `.nd-user-content`.
pub fn localized_governor_label_for(raw: &str, has_epp: bool, loc: UiLocale) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "performance" => Some(tr(loc, "性能优先", "Performance")),
        "powersave" if has_epp => Some(tr(loc, "动态调频", "Dynamic (Powersave)")),
        "powersave" => Some(tr(loc, "节能模式", "Powersave")),
        "schedutil" => Some(tr(loc, "调度跟随", "Schedutil")),
        "ondemand" => Some(tr(loc, "按需变频", "Ondemand")),
        "conservative" => Some(tr(loc, "稳健平滑", "Conservative")),
        "userspace" => Some(tr(loc, "手动定频", "Userspace")),
        _ => None,
    }
}

/// Backward-compatible governor label helper.
pub fn localized_governor_label(raw: &str, loc: UiLocale) -> Option<&'static str> {
    localized_governor_label_for(raw, false, loc)
}

/// Resolve the effective highlighted EPP token for UI display.
/// On `intel_pstate` active mode in `performance` governor, hardware locks EPP to peak performance
/// (`0x00`), which sysfs often reads back as `"default"` on Arrow Lake / Core Ultra CPUs where
/// `epp_default == 0`. Highlighting `"performance"` avoids misleading users into thinking clicking
/// peak performance had no effect.
pub fn effective_epp_for_ui(cpu: &CpuSiliconStatus) -> Option<&str> {
    if cpu.epp_locked_by_performance_governor
        && matches!(cpu.epp.as_deref(), Some("default") | Some("performance") | None)
        && cpu.available_epps.iter().any(|e| e == "performance")
    {
        return Some("performance");
    }
    cpu.epp.as_deref()
}

/// Pure single-language display label for common x86/ACPI Energy Performance Preferences (EPP).
pub fn localized_epp_label(raw: &str, loc: UiLocale) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "default" => Some(tr(loc, "默认平衡", "Default")),
        "performance" => Some(tr(loc, "最高性能", "Performance")),
        "balance_performance" => Some(tr(loc, "均衡偏性能", "Balance Perf")),
        "balance_power" => Some(tr(loc, "均衡偏节能", "Balance Power")),
        "power" => Some(tr(loc, "极致节能", "Power")),
        _ => None,
    }
}

/// Map Linux sysfs PCIe link speed strings (e.g. `"16.0 GT/s PCIe"`) to compact `GenX` notation.
pub fn pcie_speed_to_gen(speed: &str) -> String {
    let trimmed = speed.trim();
    if trimmed.starts_with("2.5") {
        "Gen1".to_string()
    } else if trimmed.starts_with("5.0") {
        "Gen2".to_string()
    } else if trimmed.starts_with("8.0") {
        "Gen3".to_string()
    } else if trimmed.starts_with("16.0") {
        "Gen4".to_string()
    } else if trimmed.starts_with("32.0") {
        "Gen5".to_string()
    } else if trimmed.starts_with("64.0") {
        "Gen6".to_string()
    } else {
        trimmed.to_string()
    }
}

fn format_pcie_pair(speed: Option<&str>, width: Option<u8>) -> Option<String> {
    match (speed.map(pcie_speed_to_gen), width) {
        (Some(pcie_gen), Some(w)) => Some(format!("{pcie_gen} x{w}")),
        (Some(pcie_gen), None) => Some(pcie_gen),
        (None, Some(w)) => Some(format!("x{w}")),
        (None, None) => None,
    }
}

/// Format PCIe link state (`Gen4 x8 (最高 Gen4 x8)` or integrated root fallback).
/// Returned string for discrete links contains `GenX xY` and should be marked `.nd-user-content`.
pub fn format_pcie_link_summary(info: &GpuHardwareDepthInfo, loc: UiLocale) -> (String, bool) {
    let cur = format_pcie_pair(info.pcie_current_speed.as_deref(), info.pcie_current_width);
    let max = format_pcie_pair(info.pcie_max_speed.as_deref(), info.pcie_max_width);
    match (cur, max) {
        (Some(c), Some(m)) if c != m => (
            match loc {
                UiLocale::ZhCn => format!("{c}（上限 {m}）"),
                UiLocale::EnUs => format!("{c} (Max {m})"),
            },
            true,
        ),
        (Some(c), Some(_)) | (Some(c), None) => (c, true),
        (None, Some(m)) => (
            match loc {
                UiLocale::ZhCn => format!("休眠（上限 {m}）"),
                UiLocale::EnUs => format!("Idle (Max {m})"),
            },
            true,
        ),
        (None, None) => (
            tr(loc, "核显直连总线", "Integrated Root").to_string(),
            false,
        ),
    }
}

/// Classify ReBAR status into `(BadgeKind, localized_text)` with graceful unavailable fallback.
pub fn format_rebar_badge(info: &GpuHardwareDepthInfo, loc: UiLocale) -> (BadgeKind, &'static str) {
    if info.rebar_likely_active {
        (BadgeKind::Ok, tr(loc, "ReBAR：已开启", "ReBAR: Enabled"))
    } else if info.pcie_current_width.is_none() && info.pcie_max_width.is_none() {
        (
            BadgeKind::Neutral,
            tr(loc, "ReBAR：不可用", "ReBAR: Unavailable"),
        )
    } else {
        (
            BadgeKind::Warn,
            tr(loc, "ReBAR：未开启", "ReBAR: Disabled"),
        )
    }
}

fn format_polkit_outcome_err(
    err: &SystemOpsError,
    cancel_zh: &'static str,
    cancel_en: &'static str,
    fail_zh: &'static str,
    fail_en: &'static str,
    loc: UiLocale,
) -> String {
    match err {
        SystemOpsError::PermissionDenied(_) => tr(loc, cancel_zh, cancel_en).to_string(),
        other => match loc {
            UiLocale::ZhCn => format!("{fail_zh}：{other}"),
            UiLocale::EnUs => format!("{fail_en}: {other}"),
        },
    }
}

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
type RenderGpusFn = Rc<dyn Fn(&[GpuHardwareDepthInfo])>;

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
    let scx_seg_slot: Rc<RefCell<Option<SegmentedControl<ScxSchedulerChoice>>>> =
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
        let badge_w = scx_badge.clone();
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

            super::confirm_suggested(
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
                    set_badge_state(
                        &badge_fin,
                        BadgeKind::Neutral,
                        tr(loc, "正在挂载调度器…", "Attaching scheduler..."),
                    );
                    let badge_done = badge_fin.clone();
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
                                    set_badge_state(
                                        &badge_done,
                                        BadgeKind::Err,
                                        tr(loc, "切换失败", "Failed"),
                                    );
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
    *scx_seg_slot.borrow_mut() = Some(scx_seg.clone());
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

    // ------------------------------------------------------------------------
    // Live state binding & async refresh slot
    // ------------------------------------------------------------------------
    let init_cpu_model = initial.cpu_topology.model_name.trim().to_string();

    let apply_snapshot: Rc<dyn Fn(&SiliconSnapshot)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let scx_b = scx_badge.clone();
        let scx_svc_b = scx_service_badge;
        let scx_ops_b = scx_ops_badge;
        let scx_seg_c = scx_seg;
        let scx_desc = scx_desc_lbl;
        let scx_hint_r = scx_hint_row;
        let scx_hint = scx_hint_lbl;
        let scx_inst = scx_install_btn;
        let busy_s = Rc::clone(&busy_scx);
        let cur_scx = Rc::clone(&current_scx_choice);

        let freq_b = cpu_freq_badge;
        let drv_b = cpu_driver_badge;
        let model_v = cpu_model_val;
        let g_row = gov_row;
        let g_flow = gov_flow;
        let e_row = epp_row;
        let e_flow = epp_flow;
        let e_hint = epp_hint_row;
        let t_lbl = turbo_state_lbl;
        let t_sw = turbo_switch.clone();
        let t_sync = Rc::clone(&turbo_syncing);
        let fb_row = cpu_fallback_row;
        let fb_lbl = cpu_fallback_lbl;
        let busy_cp = Rc::clone(&busy_cpu);
        let ref_slot_w = refresh_slot_weak.clone();

        Rc::new(move |snap: &SiliconSnapshot| {
            // 1. Update `sched_ext` section
            let scx = &snap.scx;
            cur_scx.set(scx.active_choice);
            if !scx.kernel_supported {
                set_badge_state(
                    &scx_b,
                    BadgeKind::Warn,
                    tr(loc, "内核不支持 sched_ext", "sched_ext Unsupported"),
                );
            } else if scx.state == "enabled" && scx.active_choice != ScxSchedulerChoice::DefaultEevdf
            {
                set_badge_state(
                    &scx_b,
                    BadgeKind::Ok,
                    tr(loc, "sched_ext 运行中", "sched_ext Active"),
                );
            } else {
                set_badge_state(
                    &scx_b,
                    BadgeKind::Accent,
                    tr(loc, "EEVDF 原生调度", "EEVDF Built-In"),
                );
            }

            if scx.scx_service_enabled {
                set_badge_state(
                    &scx_svc_b,
                    BadgeKind::Ok,
                    tr(loc, "scx.service 已自启", "scx.service Enabled"),
                );
            } else {
                set_badge_state(
                    &scx_svc_b,
                    BadgeKind::Neutral,
                    tr(loc, "scx.service 未自启", "scx.service Inactive"),
                );
            }

            if let Some(ref ops) = scx.active_ops
                && !ops.trim().is_empty()
            {
                let raw = ops.trim();
                let compact = format_scx_ops_short(raw);
                scx_ops_b.set_text(&compact);
                scx_ops_b.set_tooltip_text(Some(raw));
                scx_ops_b.set_visible(true);
            } else {
                scx_ops_b.set_visible(false);
            }

            let mut missing_any_scx = false;
            scx_seg_c.set_active(scx.active_choice);
            for choice in ScxSchedulerChoice::ALL {
                let installed = scx.installed_schedulers.contains(&choice);
                let usable = choice == ScxSchedulerChoice::DefaultEevdf
                    || (scx.kernel_supported && installed);
                if choice != ScxSchedulerChoice::DefaultEevdf && !installed {
                    missing_any_scx = true;
                }
                if rt_c.read_only_mode {
                    scx_seg_c.set_option_sensitive(choice, false);
                    scx_seg_c.set_option_tooltip(
                        choice,
                        Some(tr(loc, "只读预览模式", "Read-only preview")),
                    );
                } else if busy_s.get() {
                    scx_seg_c.set_option_sensitive(choice, false);
                } else if !usable {
                    scx_seg_c.set_option_sensitive(choice, false);
                    let tip = if !scx.kernel_supported {
                        tr(
                            loc,
                            "当前内核未启用 sched_ext 接口",
                            "Kernel does not expose sched_ext",
                        )
                    } else {
                        tr(
                            loc,
                            "未安装该调度器（需安装 scx-scheds 软件包）",
                            "Scheduler binary not installed (install scx-scheds)",
                        )
                    };
                    scx_seg_c.set_option_tooltip(choice, Some(tip));
                } else {
                    scx_seg_c.set_option_sensitive(choice, true);
                    let full_tip = scx_full_tooltip(choice, loc);
                    scx_seg_c.set_option_tooltip(choice, Some(&full_tip));
                }
            }
            let desc_txt = scx.active_choice.desc(loc.is_zh());
            scx_desc.set_text(desc_txt);
            scx_desc.set_tooltip_text(Some(desc_txt));

            if !scx.kernel_supported {
                scx_hint.set_text(tr(
                    loc,
                    "当前运行内核未启用 sched_ext，系统保持原生 EEVDF 调度。",
                    "Active kernel lacks sched_ext; keeping built-in EEVDF scheduler.",
                ));
                scx_inst.set_visible(false);
                scx_hint_r.set_visible(true);
            } else if missing_any_scx {
                scx_hint.set_text(tr(
                    loc,
                    "灰色选项表示对应二进制未安装；安装 Arch 官方 scx-scheds 软件包即可解锁全部调度器。",
                    "Disabled pills are not installed locally; install the Arch scx-scheds package to unlock all schedulers.",
                ));
                scx_inst.set_visible(true);
                scx_hint_r.set_visible(true);
            } else {
                scx_hint_r.set_visible(false);
            }

            // 2. Update CPU Silicon section
            let cpu = &snap.cpu;
            // Do not conflate `cpu.turbo_backend` with the active cpufreq scaling driver.
            let driver_txt = snap
                .scaling_driver
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tr(loc, "通用内核", "generic"));
            drv_b.set_text(driver_txt);

            let model_disp = if init_cpu_model.is_empty() {
                driver_txt.to_string()
            } else {
                format!("{init_cpu_model} · {driver_txt}")
            };
            model_v.set_text(&model_disp);

            if cpu.max_mhz > 0 {
                freq_b.set_text(&format!(
                    "{} MHz ({}–{} MHz)",
                    cpu.cur_avg_mhz, cpu.min_mhz, cpu.max_mhz
                ));
            } else {
                freq_b.set_text(tr(loc, "频率未知", "Clock N/A"));
            }

            // Rebuild Governor pills cleanly
            while let Some(child) = g_flow.first_child() {
                g_flow.remove(&child);
            }
            let has_epp = !cpu.available_epps.is_empty();
            if cpu.available_governors.is_empty() {
                g_row.set_visible(false);
            } else {
                g_row.set_visible(true);
                for gov in &cpu.available_governors {
                    let is_active = gov == &cpu.governor;
                    let btn = match localized_governor_label_for(gov, has_epp, loc) {
                        Some(lbl) => make_pill_button(lbl, is_active),
                        None => {
                            let b = make_pill_button(gov, is_active);
                            b.add_css_class("nd-user-content");
                            b
                        }
                    };
                    if rt_c.read_only_mode {
                        btn.set_sensitive(false);
                        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    } else if busy_cp.get() {
                        btn.set_sensitive(false);
                    } else {
                        let gov_owned = gov.clone();
                        let rt_run = rt_c.clone();
                        let coord_run = coord_c.clone();
                        let busy_flag = Rc::clone(&busy_cp);
                        let slot_w = ref_slot_w.clone();
                        let g_flow_lock = g_flow.clone();
                        btn.connect_clicked(move |clicked| {
                            if rt_run.read_only_mode || busy_flag.get() {
                                return;
                            }
                            if is_active {
                                coord_run.toast(tr(
                                    loc,
                                    "当前已处于该调频策略。",
                                    "Already using this governor.",
                                ));
                                return;
                            }
                            let disp_lbl =
                                localized_governor_label_for(&gov_owned, has_epp, loc)
                                    .unwrap_or(&gov_owned);
                            let body = match loc {
                                UiLocale::ZhCn => format!(
                                    "将通过 Polkit 管理员授权把 CPU 调频策略切换为“{disp_lbl}”。是否继续？"
                                ),
                                UiLocale::EnUs => format!(
                                    "Requests Polkit authorization to switch CPU scaling governor to \"{disp_lbl}\". Continue?"
                                ),
                            };
                            let gov_bg = gov_owned.clone();
                            let gov_msg = gov_owned.clone();
                            let rt_inner = rt_run.clone();
                            let coord_fin = coord_run.clone();
                            let busy_fin = Rc::clone(&busy_flag);
                            let slot_fin = slot_w.clone();
                            let g_lock = g_flow_lock.clone();
                            super::confirm_suggested(
                                Some(clicked),
                                tr(loc, "切换 CPU 调频策略？", "Switch CPU Governor?"),
                                &body,
                                tr(loc, "授权切换", "Authorize & Switch"),
                                loc,
                                move || {
                                    busy_fin.set(true);
                                    let mut child = g_lock.first_child();
                                    while let Some(c) = child {
                                        c.set_sensitive(false);
                                        child = c.next_sibling();
                                    }
                                    let busy_done = Rc::clone(&busy_fin);
                                    let coord_done = coord_fin.clone();
                                    let slot_done = slot_fin.clone();
                                    coord_fin.spawn_scoped(
                                        &rt_inner,
                                        async move {
                                            tokio::task::spawn_blocking(move || {
                                                set_cpu_governor_via_polkit(&gov_bg)
                                            })
                                            .await
                                            .map_err(|e| {
                                                SystemOpsError::CommandFailed(e.to_string())
                                            })?
                                        },
                                        move |res| {
                                            busy_done.set(false);
                                            match res {
                                                Ok(()) => {
                                                    let disp = localized_governor_label_for(
                                                        &gov_msg, has_epp, loc,
                                                    )
                                                    .unwrap_or(&gov_msg);
                                                    let msg = match loc {
                                                        UiLocale::ZhCn => {
                                                            format!("已应用 CPU 调频策略：{disp}")
                                                        }
                                                        UiLocale::EnUs => {
                                                            format!("Applied CPU governor: {disp}")
                                                        }
                                                    };
                                                    coord_done.toast(&msg);
                                                }
                                                Err(ref err) => {
                                                    let msg = format_polkit_outcome_err(
                                                        err,
                                                        "已取消 Polkit 授权，调频策略未变更。",
                                                        "Polkit authentication cancelled; governor unchanged.",
                                                        "设置 CPU 调频策略失败",
                                                        "Failed setting CPU governor",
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
                                || {},
                            );
                        });
                    }
                    g_flow.insert(&btn, -1);
                    if let Some(child) = g_flow.last_child() {
                        child.set_focusable(false);
                    }
                }
            }

            // Rebuild EPP pills when supported
            while let Some(child) = e_flow.first_child() {
                e_flow.remove(&child);
            }
            let effective_epp = effective_epp_for_ui(cpu).map(ToString::to_string);
            let epp_locked_perf = cpu.epp_locked_by_performance_governor;
            e_hint.set_visible(epp_locked_perf && has_epp);
            if cpu.available_epps.is_empty() {
                e_row.set_visible(false);
            } else {
                e_row.set_visible(true);
                for epp in &cpu.available_epps {
                    let is_active = effective_epp.as_deref() == Some(epp.as_str());
                    let will_switch_gov = epp_locked_perf && epp != "performance";
                    let btn = match localized_epp_label(epp, loc) {
                        Some(lbl) => make_pill_button(lbl, is_active),
                        None => {
                            let b = make_pill_button(epp, is_active);
                            b.add_css_class("nd-user-content");
                            b
                        }
                    };
                    if rt_c.read_only_mode {
                        btn.set_sensitive(false);
                        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    } else if busy_cp.get() {
                        btn.set_sensitive(false);
                    } else {
                        let epp_owned = epp.clone();
                        let rt_run = rt_c.clone();
                        let coord_run = coord_c.clone();
                        let busy_flag = Rc::clone(&busy_cp);
                        let slot_w = ref_slot_w.clone();
                        let e_flow_lock = e_flow.clone();
                        btn.connect_clicked(move |clicked| {
                            if rt_run.read_only_mode || busy_flag.get() {
                                return;
                            }
                            if is_active {
                                coord_run.toast(tr(
                                    loc,
                                    "当前已处于该 EPP 档位。",
                                    "Already using this EPP policy.",
                                ));
                                return;
                            }
                            let disp_lbl = localized_epp_label(&epp_owned, loc).unwrap_or(&epp_owned);
                            let body = match loc {
                                UiLocale::ZhCn => format!(
                                    "将通过 Polkit 管理员授权把 CPU EPP 能效偏好切换为“{disp_lbl}”。是否继续？"
                                ),
                                UiLocale::EnUs => format!(
                                    "Requests Polkit authorization to switch CPU EPP policy to \"{disp_lbl}\". Continue?"
                                ),
                            };
                            let epp_bg = epp_owned.clone();
                            let epp_msg = epp_owned.clone();
                            let rt_inner = rt_run.clone();
                            let coord_fin = coord_run.clone();
                            let busy_fin = Rc::clone(&busy_flag);
                            let slot_fin = slot_w.clone();
                            let e_lock = e_flow_lock.clone();
                            super::confirm_suggested(
                                Some(clicked),
                                tr(loc, "切换 CPU EPP 能效策略？", "Switch CPU EPP Policy?"),
                                &body,
                                tr(loc, "授权切换", "Authorize & Switch"),
                                loc,
                                move || {
                                    busy_fin.set(true);
                                    let mut child = e_lock.first_child();
                                    while let Some(c) = child {
                                        c.set_sensitive(false);
                                        child = c.next_sibling();
                                    }
                                    let busy_done = Rc::clone(&busy_fin);
                                    let coord_done = coord_fin.clone();
                                    let slot_done = slot_fin.clone();
                                    coord_fin.spawn_scoped(
                                        &rt_inner,
                                        async move {
                                            tokio::task::spawn_blocking(move || {
                                                set_cpu_epp_via_polkit(&epp_bg)
                                            })
                                            .await
                                            .map_err(|e| {
                                                SystemOpsError::CommandFailed(e.to_string())
                                            })?
                                        },
                                        move |res| {
                                            busy_done.set(false);
                                            match res {
                                                Ok(()) => {
                                                    let disp = localized_epp_label(&epp_msg, loc)
                                                        .unwrap_or(&epp_msg);
                                                    let msg = match (loc, will_switch_gov) {
                                                        (UiLocale::ZhCn, true) => {
                                                            format!("已切换 EPP 能效偏好：{disp}（已自动切换为动态调频）")
                                                        }
                                                        (UiLocale::ZhCn, false) => {
                                                            format!("已切换 EPP 能效偏好：{disp}")
                                                        }
                                                        (UiLocale::EnUs, true) => {
                                                            format!("Applied CPU EPP: {disp} (switched to dynamic scaling)")
                                                        }
                                                        (UiLocale::EnUs, false) => {
                                                            format!("Applied CPU EPP: {disp}")
                                                        }
                                                    };
                                                    coord_done.toast(&msg);
                                                }
                                                Err(ref err) => {
                                                    let msg = format_polkit_outcome_err(
                                                        err,
                                                        "已取消 Polkit 授权，EPP 能效偏好未变更。",
                                                        "Polkit authentication cancelled; EPP unchanged.",
                                                        "设置 EPP 能效偏好失败",
                                                        "Failed setting CPU EPP",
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
                                || {},
                            );
                        });
                    }
                    e_flow.insert(&btn, -1);
                    if let Some(child) = e_flow.last_child() {
                        child.set_focusable(false);
                    }
                }
            }

            // Update Turbo Boost switch
            t_sync.set(true);
            let turbo_on = cpu.turbo_enabled.unwrap_or(false);
            t_sw.set_active(turbo_on);
            t_sw.set_state(turbo_on);
            t_sync.set(false);

            if !cpu.turbo_supported {
                t_sw.set_sensitive(false);
                t_lbl.set_text(tr(
                    loc,
                    "当前硬件或虚拟化环境未开放睿频控制",
                    "Turbo control unavailable on this CPU/VM",
                ));
            } else {
                t_sw.set_sensitive(!rt_c.read_only_mode && !busy_cp.get());
                t_lbl.set_text(if turbo_on {
                    tr(
                        loc,
                        "已开启睿频加速（高负载自动升频）",
                        "Turbo Boost enabled (dynamic boost active)",
                    )
                } else {
                    tr(
                        loc,
                        "已关闭睿频（锁定基准频率以控温静音）",
                        "Turbo Boost disabled (capped at base clock for cool acoustics)",
                    )
                });
            }

            if cpu.available_governors.is_empty()
                && cpu.available_epps.is_empty()
                && !cpu.turbo_supported
            {
                fb_lbl.set_text(tr(
                    loc,
                    "提示：虚拟机或部分固件受限处理器不暴露 cpufreq 调节接口，已安全降级为只读展示。",
                    "Note: this CPU or VM does not expose cpufreq controls; silicon tuning is safely disabled.",
                ));
                fb_row.set_visible(true);
            } else {
                fb_row.set_visible(false);
            }
        })
    };

    // Wire asynchronous probe refresher (disable button while in-flight & surface errors)
    let run_refresh: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let apply_fn = Rc::clone(&apply_snapshot);
        let btn_rf = btn_refresh.clone();
        let badge_rf = scx_badge.clone();
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let badge_done = badge_rf.clone();
            let apply_done = Rc::clone(&apply_fn);
            let coord_done = coord_r.clone();
            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(probe_silicon_snapshot)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(ref snap) => apply_done(snap),
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Warn,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("探测调度器与处理器参数失败：{err}"),
                                UiLocale::EnUs => format!("Failed probing sched_ext/CPU parameters: {err}"),
                            });
                        }
                    }
                },
            );
        })
    };
    *refresh_slot.borrow_mut() = Some(Rc::clone(&run_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    {
        let rf = Rc::clone(&run_refresh);
        btn_refresh.connect_clicked(move |_| rf());
    }

    // Wire Turbo Boost Polkit switch with confirmation & clean revert
    {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let busy_cp = Rc::clone(&busy_cpu);
        let t_sync = Rc::clone(&turbo_syncing);
        let slot_w = refresh_slot_weak;

        turbo_switch.connect_state_set(move |sw, desired| {
            if t_sync.get() {
                return glib::Propagation::Proceed;
            }
            if rt_run.read_only_mode || busy_cp.get() {
                return glib::Propagation::Stop;
            }
            let heading = if desired {
                tr(loc, "开启处理器睿频加速？", "Enable CPU Turbo Boost?")
            } else {
                tr(loc, "关闭处理器睿频加速？", "Disable CPU Turbo Boost?")
            };
            let body = if desired {
                tr(
                    loc,
                    "将通过 Polkit 授权启用处理器动态睿频加速（高负载功耗与温度可能上升）。是否继续？",
                    "Requests Polkit authorization to enable dynamic CPU Turbo Boost. Continue?",
                )
            } else {
                tr(
                    loc,
                    "将通过 Polkit 授权限制处理器在基准频率运行以控温静音。是否继续？",
                    "Requests Polkit authorization to cap CPU at base clocks for cooler operation. Continue?",
                )
            };
            let sw_run = sw.clone();
            let sw_cancel = sw.clone();
            let sync_cancel = Rc::clone(&t_sync);
            let sync_fin = Rc::clone(&t_sync);
            let busy_fin = Rc::clone(&busy_cp);
            let rt_inner = rt_run.clone();
            let coord_fin = coord_run.clone();
            let slot_fin = slot_w.clone();

            super::confirm_suggested(
                Some(sw),
                heading,
                body,
                tr(loc, "授权应用", "Authorize & Apply"),
                loc,
                move || {
                    busy_fin.set(true);
                    sw_run.set_sensitive(false);
                    let sw_done = sw_run.clone();
                    let sync_done = Rc::clone(&sync_fin);
                    let busy_done = Rc::clone(&busy_fin);
                    let coord_done = coord_fin.clone();
                    let slot_done = slot_fin.clone();

                    coord_fin.spawn_scoped(
                        &rt_inner,
                        async move {
                            tokio::task::spawn_blocking(move || set_cpu_turbo_via_polkit(desired))
                                .await
                                .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            busy_done.set(false);
                            // Leave sensitivity controlled by the subsequent `apply_snapshot` refresh.
                            match res {
                                Ok(()) => {
                                    sync_done.set(true);
                                    sw_done.set_active(desired);
                                    sw_done.set_state(desired);
                                    sync_done.set(false);
                                    coord_done.toast(if desired {
                                        tr(loc, "已开启处理器睿频加速。", "Enabled CPU Turbo Boost.")
                                    } else {
                                        tr(loc, "已关闭处理器睿频加速。", "Disabled CPU Turbo Boost.")
                                    });
                                }
                                Err(ref err) => {
                                    sync_done.set(true);
                                    sw_done.set_active(!desired);
                                    sw_done.set_state(!desired);
                                    sync_done.set(false);
                                    let msg = format_polkit_outcome_err(
                                        err,
                                        "已取消 Polkit 授权，睿频状态未变更。",
                                        "Polkit authentication cancelled; Turbo Boost unchanged.",
                                        "切换睿频加速失败",
                                        "Failed toggling Turbo Boost",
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
                    sync_cancel.set(true);
                    sw_cancel.set_active(!desired);
                    sw_cancel.set_state(!desired);
                    sync_cancel.set(false);
                },
            );
            glib::Propagation::Stop
        });
    }

    // Trigger non-blocking initial probe off the UI thread
    run_refresh();

    card
}

/// Build the compact **GPU Silicon & Acceleration Depth Strip** embedded inside `"perf-cockpit"`.
pub fn build_gpu_depth_strip(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title = build_group_label(tr(
        loc,
        "显卡总线、ReBAR 与硬件加速深度",
        "GPU Silicon, PCIe Link & Acceleration Depth",
    ));
    title.set_hexpand(true);

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新硬件", "Refresh"), false);

    hdr.append(&title);
    hdr.append(&count_badge);
    hdr.append(&refresh_btn);
    strip.append(&hdr);

    let list_box = build_list();
    let loading_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    loading_row.add_css_class("nd-row");
    let loading_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在枚举 PCIe 链路、ReBAR、Vulkan 与 VA-API 硬件加速信息…",
        "Probing PCIe link, ReBAR, Vulkan ICDs, and VA-API drivers...",
    )));
    loading_lbl.add_css_class("nd-caption");
    loading_lbl.set_halign(gtk4::Align::Start);
    loading_lbl.set_xalign(0.0);
    loading_lbl.set_wrap(true);
    loading_row.append(&loading_lbl);
    list_box.append(&loading_row);
    strip.append(&list_box);

    let render_gpus: RenderGpusFn = {
        let lb = list_box;
        let cb = count_badge.clone();
        Rc::new(move |gpus: &[GpuHardwareDepthInfo]| {
            clear_box_children(&lb);
            cb.set_text(&match loc {
                UiLocale::ZhCn => format!("{} 块显卡", gpus.len()),
                UiLocale::EnUs => format!("{} GPUs", gpus.len()),
            });

            if gpus.is_empty() {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty_row.add_css_class("nd-row");
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到受支持的 DRM 显卡设备。",
                    "No supported DRM graphics adapters detected.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                empty_row.append(&empty);
                lb.append(&empty_row);
                return;
            }

            for gpu in gpus {
                let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                card.add_css_class("nd-row");

                // Top line: Model name + PCI BDF + Driver + ReBAR badge
                let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(if gpu.model_name.trim().is_empty() {
                    &gpu.pci_bdf
                } else {
                    gpu.model_name.trim()
                }));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_hexpand(true);
                configure_ellipsize(&name_lbl, 38);

                let bdf_badge = gtk4::Label::new(Some(&gpu.pci_bdf));
                bdf_badge.add_css_class("nd-badge");
                bdf_badge.add_css_class("nd-tabular");
                bdf_badge.add_css_class("nd-user-content");

                let drv_badge = gtk4::Label::new(Some(&gpu.driver));
                drv_badge.add_css_class("nd-badge");
                drv_badge.add_css_class("nd-badge-accent");
                drv_badge.add_css_class("nd-user-content");

                let (rebar_kind, rebar_txt) = format_rebar_badge(gpu, loc);
                let rebar_badge = gtk4::Label::new(None);
                set_badge_state(&rebar_badge, rebar_kind, rebar_txt);

                top.append(&name_lbl);
                top.append(&bdf_badge);
                top.append(&drv_badge);
                top.append(&rebar_badge);
                card.append(&top);

                // Middle line: PCIe Link & VRAM capacity
                let mid = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let pcie_k = gtk4::Label::new(Some(tr(loc, "PCIe 链路：", "PCIe Link:")));
                pcie_k.add_css_class("nd-caption");
                let (pcie_txt, is_raw_pcie) = format_pcie_link_summary(gpu, loc);
                let pcie_v = gtk4::Label::new(Some(&pcie_txt));
                pcie_v.add_css_class("nd-badge");
                pcie_v.add_css_class("nd-tabular");
                if is_raw_pcie {
                    pcie_v.add_css_class("nd-user-content");
                }
                mid.append(&pcie_k);
                mid.append(&pcie_v);

                if let Some(vram_bytes) = gpu.vram_total_bytes {
                    let vram_badge = gtk4::Label::new(Some(&match loc {
                        UiLocale::ZhCn => format!("VRAM：{}", format_bytes_compact(vram_bytes)),
                        UiLocale::EnUs => format!("VRAM: {}", format_bytes_compact(vram_bytes)),
                    }));
                    vram_badge.add_css_class("nd-badge");
                    vram_badge.add_css_class("nd-tabular");
                    mid.append(&vram_badge);
                }
                card.append(&mid);

                // Bottom line: Vulkan ICDs & VA-API Drivers
                let accel = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                let vk_k = gtk4::Label::new(Some(tr(loc, "Vulkan 驱动：", "Vulkan:")));
                vk_k.add_css_class("nd-caption");
                let vk_txt = if gpu.vulkan_icds.is_empty() {
                    tr(loc, "未检测到", "None").to_string()
                } else {
                    gpu.vulkan_icds.join(", ")
                };
                let vk_v = gtk4::Label::new(Some(&vk_txt));
                vk_v.add_css_class("nd-caption");
                vk_v.add_css_class("nd-user-content");
                vk_v.set_halign(gtk4::Align::Start);
                vk_v.set_hexpand(true);
                configure_ellipsize(&vk_v, 42);

                let va_k = gtk4::Label::new(Some(tr(loc, "VA-API：", "VA-API:")));
                va_k.add_css_class("nd-caption");
                let va_txt = if gpu.vaapi_drivers.is_empty() {
                    tr(loc, "未检测到", "None").to_string()
                } else {
                    gpu.vaapi_drivers.join(", ")
                };
                let va_v = gtk4::Label::new(Some(&va_txt));
                va_v.add_css_class("nd-caption");
                va_v.add_css_class("nd-user-content");
                va_v.set_halign(gtk4::Align::Start);
                configure_ellipsize(&va_v, 28);

                accel.append(&vk_k);
                accel.append(&vk_v);
                accel.append(&va_k);
                accel.append(&va_v);
                card.append(&accel);

                lb.append(&card);
            }
        })
    };

    let run_probe: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let render_fn = Rc::clone(&render_gpus);
        let btn_rf = refresh_btn.clone();
        let badge_rf = count_badge;
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let badge_done = badge_rf.clone();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_p.clone();
            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::task::spawn_blocking(probe_gpu_hardware_depth)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(gpus) => render_done(&gpus),
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Warn,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("探测显卡总线信息失败：{err}"),
                                UiLocale::EnUs => format!("Failed probing GPU hardware depth: {err}"),
                            });
                        }
                    }
                },
            );
        })
    };

    {
        let rp = Rc::clone(&run_probe);
        refresh_btn.connect_clicked(move |_| rp());
    }

    run_probe();
    strip
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn scx_and_silicon_copy_passes_strict_single_language_audit() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for choice in ScxSchedulerChoice::ALL {
                let pill = scx_pill_label(choice, loc);
                assert_eq!(validate_single_language_copy(loc, pill), Ok(()));
                let desc = choice.desc(loc.is_zh());
                assert_eq!(validate_single_language_copy(loc, desc), Ok(()));
            }
            for gov in [
                "performance",
                "powersave",
                "schedutil",
                "ondemand",
                "conservative",
                "userspace",
            ] {
                let lbl = localized_governor_label(gov, loc).unwrap();
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            }
            for epp in [
                "default",
                "performance",
                "balance_performance",
                "balance_power",
                "power",
            ] {
                let lbl = localized_epp_label(epp, loc).unwrap();
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            }

            let static_strings = [
                tr(
                    loc,
                    "sched_ext 内核调度与处理器硅基调控",
                    "sched_ext Kernel Scheduler & CPU Silicon Control",
                ),
                tr(
                    loc,
                    "实时切换 Linux sched_ext 调度器，并统一调节处理器调速器、EPP 能效偏好与睿频开关。",
                    "Switch live Linux sched_ext BPF schedulers and tune CPU scaling governor, EPP, and Turbo Boost via Polkit.",
                ),
                tr(
                    loc,
                    "sched_ext 内核调度器切换",
                    "Live sched_ext (scx) Kernel Scheduler",
                ),
                tr(loc, "scx.service 已自启", "scx.service Enabled"),
                tr(loc, "scx.service 未自启", "scx.service Inactive"),
                tr(
                    loc,
                    "处理器调速器、EPP 与睿频加速",
                    "CPU Silicon Governor, EPP & Turbo Boost",
                ),
                tr(loc, "处理器与调频驱动：", "Processor & Driver:"),
                tr(loc, "调频策略：", "Governor:"),
                tr(loc, "EPP 能效：", "EPP Policy:"),
                tr(loc, "睿频加速：", "Turbo Boost:"),
                tr(
                    loc,
                    "显卡总线、ReBAR 与硬件加速深度",
                    "GPU Silicon, PCIe Link & Acceleration Depth",
                ),
                tr(loc, "PCIe 链路：", "PCIe Link:"),
                tr(loc, "Vulkan 驱动：", "Vulkan:"),
                tr(loc, "VA-API：", "VA-API:"),
            ];
            for s in static_strings {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy failed ({loc:?}): {s:?}"
                );
            }
        }
    }

    #[test]
    fn gpu_pcie_gen_and_rebar_helpers_handle_dgpu_igpu_and_missing_fields() {
        assert_eq!(pcie_speed_to_gen("16.0 GT/s PCIe"), "Gen4");
        assert_eq!(pcie_speed_to_gen("32.0 GT/s PCIe"), "Gen5");
        assert_eq!(pcie_speed_to_gen("8.0 GT/s PCIe"), "Gen3");

        let dgpu = GpuHardwareDepthInfo {
            pci_bdf: "0000:03:00.0".into(),
            model_name: "Intel Arc B580".into(),
            driver: "xe".into(),
            pcie_current_speed: Some("16.0 GT/s PCIe".into()),
            pcie_current_width: Some(8),
            pcie_max_speed: Some("16.0 GT/s PCIe".into()),
            pcie_max_width: Some(8),
            vram_total_bytes: Some(12 * 1024 * 1024 * 1024),
            rebar_likely_active: true,
            vulkan_icds: vec!["libvulkan_intel.so (1.4.363)".into()],
            vaapi_drivers: vec!["iHD_drv_video.so".into()],
        };
        let (link, is_raw) = format_pcie_link_summary(&dgpu, UiLocale::ZhCn);
        assert_eq!(link, "Gen4 x8");
        assert!(is_raw);
        assert_eq!(format_rebar_badge(&dgpu, UiLocale::ZhCn).0, BadgeKind::Ok);

        let igpu = GpuHardwareDepthInfo {
            pci_bdf: "0000:00:02.0".into(),
            model_name: "AMD Radeon Graphics".into(),
            driver: "amdgpu".into(),
            pcie_current_speed: None,
            pcie_current_width: None,
            pcie_max_speed: None,
            pcie_max_width: None,
            vram_total_bytes: None,
            rebar_likely_active: false,
            vulkan_icds: Vec::new(),
            vaapi_drivers: Vec::new(),
        };
        let (igpu_link, igpu_raw) = format_pcie_link_summary(&igpu, UiLocale::ZhCn);
        assert_eq!(igpu_link, "核显直连总线");
        assert!(!igpu_raw);
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &igpu_link),
            Ok(())
        );
        assert_eq!(
            format_rebar_badge(&igpu, UiLocale::ZhCn).0,
            BadgeKind::Neutral
        );
    }
}
