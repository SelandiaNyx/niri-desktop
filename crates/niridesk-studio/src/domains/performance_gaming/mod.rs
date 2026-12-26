//! Domain 6 — Deep Kernel, Silicon, Hardware Sensors, Gaming & Tasks (`StudioTab::PerformanceGaming`).
//!
//! - **What this file owns**:
//!   Thin orchestrator that assembles Domain 6 as a 5-sub-tab segmented workspace
//!   (`build_subtab_workspace`) under a fixed editorial hero banner, keeping
//!   `build_performance_gaming_domain` signature 100% compatible with `window.rs`:
//!   1. Sub-tab `"sched"` (`性能与调度` / `Performance & Scheduler`):
//!      - `"perf-modes"` (`perf_modes_card`)
//!      - `"perf-scx-silicon"` (`silicon_scx`)
//!   2. Sub-tab `"sensors"` (`监控与传感器` / `Telemetry & Sensors`):
//!      - `"perf-cockpit"` (`cockpit_card`)
//!      - `"perf-net-disk-io"` (`io_monitor`)
//!      - `"perf-hwmon-matrix"` (`hwmon_usb_power`)
//!      - `"perf-device-tree"` (`device_tree_ui`)
//!   3. Sub-tab `"gaming"` (`游戏与绑核` / `Gaming & Affinity`):
//!      - `"perf-mangohud"` / `"perf-gpu-routing"` / `"perf-app-profiles"` (`gaming_affinity`)
//!   4. Sub-tab `"tasks"` (`任务管理器` / `Task Manager`):
//!      - `"perf-processes"` (`task_manager`)
//!   5. Sub-tab `"power-usb"` (`外设与电源` / `USB & Power`):
//!      - `"perf-wireless-battery"` (`wireless_battery`)
//!      - `"perf-power-timers"` (`power_timers_card`)
//!      - `"perf-usb-power"` (`hwmon_usb_power`)
//!      - `"perf-power-endurance"` (`power_endurance_ui`)
//!      - `"perf-wakeup-sources"` (`wakeup_sources_ui`)
//!
//!   Also provides shared `confirm_suggested` / `confirm_destructive_with_cancel` alert helpers and
//!   hero badge/description formatters.
//! - **Explicitly does NOT touch**: Never edits `domains/mod.rs`, `window.rs`, `search_jump.rs`,
//!   or `niridesk-sys`, and never performs blocking probes or Polkit writes during build.
//! - **Fault-isolation & safety boundaries**: Each sub-tab has its own vertical `ScrolledWindow`
//!   registered via `coord.register_card_in_subtab` so `Ctrl+K` jumps activate the owning sub-tab
//!   first and scroll its exact viewport; live telemetry timers pause automatically when hidden.

pub mod device_tree_ui;
pub mod gaming_affinity;
pub mod hwmon_usb_power;
pub mod io_monitor;
pub mod power_endurance_ui;
pub mod silicon_scx;
pub mod task_manager;
pub mod task_manager_tree;
pub mod wakeup_sources_ui;
pub mod wireless_battery;

mod cockpit_card;
mod perf_modes_card;
mod power_timers_card;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::{contains_cjk, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::CpuTopologyInfo;

use crate::domains::sanitize::sanitize_single_line;
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, SubtabSpec, build_disclosure, build_domain_frame,
    create_subtab_scroller,
};
use crate::i18n_helpers::perf_mode_copy;
use crate::runtime::{StudioInitialData, StudioRuntime};

use self::cockpit_card::build_cockpit_card;
use self::perf_modes_card::build_perf_modes_card;
use self::power_timers_card::build_power_timers_card;

/// Show a calm `Suggested`-appearance confirmation dialog for reversible privileged actions.
pub(super) fn confirm_suggested<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    locale: UiLocale,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", tr(locale, "取消", "Cancel"));
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_slot = Rc::new(RefCell::new(Some(on_confirm)));
    let cancel_slot = Rc::new(RefCell::new(Some(on_cancel)));
    let confirm_cb = Rc::clone(&confirm_slot);
    let cancel_cb = Rc::clone(&cancel_slot);
    dialog.connect_response(None, move |_dlg, response| {
        if response == "confirm" {
            if let Some(f) = confirm_cb.borrow_mut().take() {
                f();
            }
        } else if let Some(c) = cancel_cb.borrow_mut().take() {
            c();
        }
    });
    dialog.present(parent);
}

/// Show a `Destructive`-appearance confirmation dialog with a cancel callback for `Switch` revert.
pub(super) fn confirm_destructive_with_cancel<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    locale: UiLocale,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", tr(locale, "取消", "Cancel"));
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_slot = Rc::new(RefCell::new(Some(on_confirm)));
    let cancel_slot = Rc::new(RefCell::new(Some(on_cancel)));
    let confirm_cb = Rc::clone(&confirm_slot);
    let cancel_cb = Rc::clone(&cancel_slot);
    dialog.connect_response(None, move |_dlg, response| {
        if response == "confirm" {
            if let Some(f) = confirm_cb.borrow_mut().take() {
                f();
            }
        } else if let Some(c) = cancel_cb.borrow_mut().take() {
            c();
        }
    });
    dialog.present(parent);
}

pub(super) fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 5] {
    [
        (
            "sched",
            tr(loc, "性能与调度", "Performance & Scheduler"),
            "speedometer-symbolic",
        ),
        (
            "sensors",
            tr(loc, "监控与传感器", "Telemetry & Sensors"),
            "utilities-system-monitor-symbolic",
        ),
        (
            "gaming",
            tr(loc, "游戏与绑核", "Gaming & Affinity"),
            "input-gaming-symbolic",
        ),
        (
            "tasks",
            tr(loc, "任务管理器", "Task Manager"),
            "system-run-symbolic",
        ),
        (
            "power-usb",
            tr(loc, "外设与电源", "USB & Power"),
            "system-shutdown-symbolic",
        ),
    ]
}

/// Construct Domain 6 (`PerformanceGaming`) as a 5-sub-tab workspace wrapped in the outer viewport.
pub fn build_performance_gaming_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let init_mode = initial.shell_snapshot.perf_mode;
    let (mode_title, _, _) = perf_mode_copy(init_mode, loc);
    let init_hero_badge = format_perf_hero_badge(mode_title, initial.shell_snapshot.perf_auto, loc);

    let primary_gpu_name = initial
        .telemetry
        .as_ref()
        .and_then(|t| t.primary_gpu())
        .map(|g| g.info.model_name.trim())
        .filter(|s| !s.is_empty());
    let hero_desc = format_perf_hero_desc(primary_gpu_name, loc);

    // Build 5 independent sub-tab viewports, each with its own vertical `ScrolledWindow`
    let (sched_scroller, sched_page) = create_subtab_scroller();
    let (sensors_scroller, sensors_page) = create_subtab_scroller();
    let (gaming_scroller, gaming_page) = create_subtab_scroller();
    let (tasks_scroller, tasks_page) = create_subtab_scroller();
    let (power_usb_scroller, power_usb_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 5] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            sched_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            sensors_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            gaming_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            tasks_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[4].0,
            meta[4].1,
            meta[4].2,
            power_usb_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let frame = build_domain_frame(&init_hero_badge, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hero_badge = frame.status_badge;
    hero_badge.set_tooltip_text(Some(&hero_desc));

    let app_index_rc: Rc<DesktopAppIndex> =
        Rc::new(DesktopAppIndex::from_apps(&initial.desktop_apps));
    let cpu_topo_rc: Rc<CpuTopologyInfo> = Rc::new(initial.cpu_topology.clone());

    // Sub-tab 1 ("sched"): "perf-modes" + "perf-scx-silicon"
    let perf_card = build_perf_modes_card(runtime, initial, coord, &hero_badge, loc);
    coord.register_card_in_subtab(
        "perf-modes",
        &pane.switch_to,
        "sched",
        &sched_scroller,
        &perf_card,
    );
    sched_page.append(&perf_card);

    let scx_silicon_card = silicon_scx::build_scx_silicon_card(runtime, initial, coord);
    coord.register_card_in_subtab(
        "perf-scx-silicon",
        &pane.switch_to,
        "sched",
        &sched_scroller,
        &scx_silicon_card,
    );
    sched_page.append(&scx_silicon_card);

    // Sub-tab 2 ("sensors"): "perf-cockpit" + "perf-net-disk-io" + "perf-hwmon-matrix" + "perf-device-tree"
    let cockpit_card = build_cockpit_card(runtime, initial, coord, &sensors_scroller, loc);
    coord.register_card_in_subtab(
        "perf-cockpit",
        &pane.switch_to,
        "sensors",
        &sensors_scroller,
        &cockpit_card,
    );
    sensors_page.append(&cockpit_card);

    let net_disk_card =
        io_monitor::build_net_disk_io_card(runtime, coord, &sensors_scroller, loc);
    coord.register_card_in_subtab(
        "perf-net-disk-io",
        &pane.switch_to,
        "sensors",
        &sensors_scroller,
        &net_disk_card,
    );
    sensors_page.append(&net_disk_card);

    let hwmon_card = hwmon_usb_power::build_hwmon_matrix_card(runtime, coord);
    coord.register_card_in_subtab(
        "perf-hwmon-matrix",
        &pane.switch_to,
        "sensors",
        &sensors_scroller,
        &hwmon_card,
    );
    let hwmon_disc = build_disclosure(
        tr(
            loc,
            "全系统 hwmon 温度与风扇矩阵",
            "Full-System hwmon Thermal & Fan Matrix",
        ),
        None,
        false,
        &hwmon_card,
    );
    sensors_page.append(&hwmon_disc);

    let device_tree_card = device_tree_ui::build_device_tree_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "perf-device-tree",
        &pane.switch_to,
        "sensors",
        &sensors_scroller,
        &device_tree_card,
    );
    let device_tree_disc = build_disclosure(
        tr(loc, "PCIe / IOMMU 与 USB 设备拓扑树", "PCIe / IOMMU & USB Device Tree"),
        None,
        false,
        &device_tree_card,
    );
    sensors_page.append(&device_tree_disc);

    // Sub-tab 3 ("gaming"): "perf-mangohud" + "perf-gpu-routing" ("perf-app-profiles")
    let mh_card = gaming_affinity::build_mangohud_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "perf-mangohud",
        &pane.switch_to,
        "gaming",
        &gaming_scroller,
        &mh_card,
    );
    gaming_page.append(&mh_card);

    let route_card = gaming_affinity::build_gpu_routing_card(
        runtime,
        initial,
        coord,
        &app_index_rc,
        &cpu_topo_rc,
        loc,
    );
    coord.register_card_in_subtab(
        "perf-gpu-routing",
        &pane.switch_to,
        "gaming",
        &gaming_scroller,
        &route_card,
    );
    coord.register_card_in_subtab(
        "perf-app-profiles",
        &pane.switch_to,
        "gaming",
        &gaming_scroller,
        &route_card,
    );
    gaming_page.append(&route_card);

    // Sub-tab 4 ("tasks"): "perf-processes"
    let proc_card = task_manager::build_task_manager_card(
        runtime,
        initial,
        coord,
        &tasks_scroller,
        &app_index_rc,
        &cpu_topo_rc,
        loc,
    );
    coord.register_card_in_subtab(
        "perf-processes",
        &pane.switch_to,
        "tasks",
        &tasks_scroller,
        &proc_card,
    );
    tasks_page.append(&proc_card);

    // Sub-tab 5 ("power-usb"): "perf-wireless-battery" + "perf-power-timers" + "perf-usb-power" + endurance + wakeup
    let wireless_bat_card = wireless_battery::build_wireless_battery_card(runtime, coord);
    coord.register_card_in_subtab(
        "perf-wireless-battery",
        &pane.switch_to,
        "power-usb",
        &power_usb_scroller,
        &wireless_bat_card,
    );
    power_usb_page.append(&wireless_bat_card);

    let pwr_card = build_power_timers_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "perf-power-timers",
        &pane.switch_to,
        "power-usb",
        &power_usb_scroller,
        &pwr_card,
    );
    power_usb_page.append(&pwr_card);

    let usb_power_card = hwmon_usb_power::build_usb_power_card(runtime, coord);
    coord.register_card_in_subtab(
        "perf-usb-power",
        &pane.switch_to,
        "power-usb",
        &power_usb_scroller,
        &usb_power_card,
    );
    power_usb_page.append(&usb_power_card);

    let endurance_card = power_endurance_ui::build_power_endurance_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "perf-power-endurance",
        &pane.switch_to,
        "power-usb",
        &power_usb_scroller,
        &endurance_card,
    );
    power_usb_page.append(&endurance_card);

    let wakeup_card = wakeup_sources_ui::build_wakeup_sources_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "perf-wakeup-sources",
        &pane.switch_to,
        "power-usb",
        &power_usb_scroller,
        &wakeup_card,
    );
    power_usb_page.append(&wakeup_card);

    outer_scroller
}

pub(super) fn format_perf_hero_badge(mode_title: &str, auto_on: bool, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "{mode_title} · 自动游戏：{}",
            if auto_on { "开启" } else { "关闭" }
        ),
        UiLocale::EnUs => format!(
            "{mode_title} · Auto-Gaming: {}",
            if auto_on { "On" } else { "Off" }
        ),
    }
}

const MAX_HERO_GPU_MODEL_CHARS: usize = 96;

pub(super) fn format_perf_hero_desc(gpu_model: Option<&str>, loc: UiLocale) -> String {
    let cleaned = gpu_model
        .map(|s| sanitize_single_line(s, MAX_HERO_GPU_MODEL_CHARS))
        .filter(|s| !s.is_empty());
    match loc {
        UiLocale::ZhCn => {
            let gpu_label = cleaned
                .as_deref()
                .filter(|name| validate_single_language_copy(UiLocale::ZhCn, name).is_ok())
                .unwrap_or("显卡设备");
            format!(
                "统筹性能档位、sched_ext 调度与处理器调控，监控 {gpu_label}、全系统 hwmon 传感器、应用绑核、实时进程与 USB 电源策略。"
            )
        }
        UiLocale::EnUs => {
            let gpu_label = cleaned
                .as_deref()
                .filter(|name| {
                    !contains_cjk(name) && validate_single_language_copy(UiLocale::EnUs, name).is_ok()
                })
                .unwrap_or("GPU");
            format!(
                "Orchestrate profiles, sched_ext and CPU silicon, live {gpu_label} & hwmon sensors, app affinity, task manager, and USB power policy."
            )
        }
    }
}
