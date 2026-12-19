//! Domain 6 — Deep Kernel, Silicon, Hardware Sensors, Gaming & Tasks (`StudioTab::PerformanceGaming`).
//!
//! - **What this file owns**:
//!   Assembles Domain 6 as a 5-sub-tab segmented workspace (`build_subtab_workspace`) under a fixed
//!   editorial hero banner, keeping `build_performance_gaming_domain` signature 100% compatible with
//!   `window.rs`:
//!   1. Sub-tab `"sched"` (`性能与调度` / `Performance & Scheduler`):
//!      - `"perf-modes"`: 4-stage `PerfMode` + Auto-Gaming + `scx`/`GameMode` status.
//!      - `"perf-scx-silicon"` (`silicon_scx`): Live `sched_ext` (`scx`) switcher + CPU silicon
//!        governor, EPP & Turbo Boost Polkit controls.
//!   2. Sub-tab `"sensors"` (`监控与传感器` / `Telemetry & Sensors`):
//!      - `"perf-cockpit"`: Dual Cairo CPU/GPU sparklines + RAM/VRAM meters + GPU Silicon & PCIe
//!        Acceleration Depth strip (`silicon_scx`).
//!      - `"perf-net-disk-io"` (`io_monitor`): Dual-series live Network RX/TX & Physical Disk
//!        Read/Write + IOPS Cairo waveforms with per-interface & per-drive live stat badges.
//!      - `"perf-hwmon-matrix"` (`hwmon_usb_power`): Full-system `hwmon` thermal & fan RPM matrix.
//!      - `"perf-device-tree"` (`device_tree_ui`): Searchable PCIe / IOMMU & USB topology inspector
//!        with one-click sanitized diagnostic report export.
//!   3. Sub-tab `"gaming"` (`游戏与绑核` / `Gaming & Affinity`):
//!      - `"perf-mangohud"` (`gaming_affinity`): 4-preset MangoHud overlay switcher.
//!      - `"perf-gpu-routing"` / `"perf-app-profiles"` (`gaming_affinity`): Per-app dGPU/iGPU routing,
//!        categorized CPU core affinity (`P-Core` / `E-Core` / `HT` / `Waydroid` LXC), and unified
//!        launch recipes (`GameMode`, `MangoHud`, `Force Wayland`, `custom_env`).
//!   4. Sub-tab `"tasks"` (`任务管理器` / `Task Manager`):
//!      - `"perf-processes"` (`task_manager`): Live `/proc` & DRM GPU task manager.
//!   5. Sub-tab `"power-usb"` (`外设与电源` / `USB & Power`):
//!      - `"perf-wireless-battery"` (`wireless_battery`): Unified wireless peripheral battery hub
//!        (`UPower`, `sysfs`, `BlueZ`, Razer `hidraw`), BlueZ experimental toggle & udev permission fix.
//!      - `"perf-power-timers"`: Idle Auto-Lock, Screen-Off & Suspend timers (`power.json`).
//!      - `"perf-usb-power"` (`hwmon_usb_power`): USB peripheral anti-autosuspend (`udev`),
//!        laptop battery charge limits (`tmpfiles.d`), and `logind` power/lid policy.
//! - **Explicitly does NOT touch**: Never edits `domains/mod.rs`, `window.rs`, `search_jump.rs`,
//!   or `selandia-sys`, and never performs blocking probes or Polkit writes during build.
//! - **Fault-isolation & safety boundaries**: Each sub-tab has its own vertical `ScrolledWindow`
//!   registered via `coord.register_card_in_subtab` so `Ctrl+K` jumps activate the owning sub-tab
//!   first and scroll its exact viewport; live telemetry timers pause automatically when hidden.

pub mod device_tree_ui;
pub mod gaming_affinity;
pub mod hwmon_usb_power;
pub mod io_monitor;
pub mod silicon_scx;
pub mod task_manager;
pub mod wireless_battery;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::{Rgb, contains_cjk, tr, validate_single_language_copy};
use selandia_ipc::{DaemonRequest, IpcClient, PerfMode, StudioTab, UiLocale};
use selandia_sys::{CpuTopologyInfo, SystemTelemetrySnapshot, state_root_dir};

use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, SubtabSpec, build_domain_hero,
    build_section_card, build_subtab_workspace, configure_ellipsize, create_subtab_scroller,
    make_pill_button, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{format_bytes_compact, perf_mode_copy};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

const SPARKLINE_LEN: usize = 48;

fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 5] {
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

    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(16);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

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

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "硬件调度、传感器与进程", "KERNEL, SILICON & HARDWARE"),
        tr(loc, "性能与硬件", "Performance & Hardware"),
        &hero_desc,
        &init_hero_badge,
    );
    outer_box.append(&hero);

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
    let pane = build_subtab_workspace(&subtabs);
    coord.bind_stack_motion(&pane.stack);
    outer_box.append(&pane.container);

    let app_index_rc: Rc<DesktopAppIndex> =
        Rc::new(DesktopAppIndex::from_apps(&initial.desktop_apps));
    let cpu_topo_rc: Rc<CpuTopologyInfo> = Rc::new(initial.cpu_topology.clone());

    // ========================================================================
    // Sub-tab 1 ("sched"): "perf-modes" + "perf-scx-silicon"
    // ========================================================================
    let perf_card = build_perf_modes_card(runtime, initial, &hero_badge, loc);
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

    // ========================================================================
    // Sub-tab 2 ("sensors"): "perf-cockpit" + "perf-net-disk-io" + "perf-hwmon-matrix" + "perf-device-tree"
    // ========================================================================
    let cockpit_card =
        build_cockpit_card(runtime, initial, coord, &sensors_scroller, loc);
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
    sensors_page.append(&hwmon_card);

    let device_tree_card = device_tree_ui::build_device_tree_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "perf-device-tree",
        &pane.switch_to,
        "sensors",
        &sensors_scroller,
        &device_tree_card,
    );
    sensors_page.append(&device_tree_card);

    // ========================================================================
    // Sub-tab 3 ("gaming"): "perf-mangohud" + "perf-gpu-routing" ("perf-app-profiles")
    // ========================================================================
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

    // ========================================================================
    // Sub-tab 4 ("tasks"): "perf-processes"
    // ========================================================================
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

    // ========================================================================
    // Sub-tab 5 ("power-usb"): "perf-wireless-battery" + "perf-power-timers" + "perf-usb-power"
    // ========================================================================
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

    outer_scroller
}

fn build_perf_modes_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Box {
    let init_mode = initial.shell_snapshot.perf_mode;
    let (perf_card, perf_actions, perf_body) = build_section_card(
        tr(loc, "四档性能模式与游戏调度", "Performance Profiles & Gaming Schedulers"),
        Some(tr(
            loc,
            "协同调节处理器能效策略、PipeWire 音频缓冲帧与 Niri VRR 可变刷新率。",
            "Synchronize processor energy preference, PipeWire low-latency quantum, and Niri VRR.",
        )),
    );

    let gs = &initial.gaming_sched;
    let sched_txt = match loc {
        UiLocale::ZhCn => format!(
            "sched_ext：{} · GameMode：{}",
            if gs.scx_scheds_installed {
                "已安装"
            } else {
                "标准内核调度"
            },
            if gs.gamemoded_active {
                "运行中"
            } else if gs.gamemoded_installed {
                "就绪"
            } else {
                "未安装"
            }
        ),
        UiLocale::EnUs => format!(
            "sched_ext: {} · GameMode: {}",
            if gs.scx_scheds_installed {
                "Installed"
            } else {
                "CFS/EEVDF"
            },
            if gs.gamemoded_active {
                "Active"
            } else if gs.gamemoded_installed {
                "Ready"
            } else {
                "Optional"
            }
        ),
    };
    let sched_badge = gtk4::Label::new(Some(&sched_txt));
    sched_badge.add_css_class("nyx-badge");

    let auto_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let auto_lbl = gtk4::Label::new(Some(tr(loc, "游戏全屏自动提频", "Auto-Gaming Boost")));
    auto_lbl.add_css_class("nyx-caption");
    let auto_switch = gtk4::Switch::builder()
        .active(initial.shell_snapshot.perf_auto)
        .valign(gtk4::Align::Center)
        .build();
    auto_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        auto_lbl.upcast_ref(),
    ])]);
    auto_switch.set_tooltip_text(Some(tr(
        loc,
        "检测到全屏游戏或 Steam 进程时自动切换性能调度与低延迟策略",
        "Automatically boost performance & low-latency policy when fullscreen games run",
    )));
    set_pointer(&auto_switch);
    auto_box.append(&auto_lbl);
    auto_box.append(&auto_switch);

    perf_actions.append(&sched_badge);
    perf_actions.append(&auto_box);

    let mode_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let mode_buttons: Rc<RefCell<Vec<(PerfMode, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));

    for (idx, mode) in PerfMode::ALL.into_iter().enumerate() {
        let (title, desc, css_slug) = perf_mode_copy(mode, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-archetype-card");
        btn.add_css_class(css_slug);
        if mode == init_mode {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let t_lbl = gtk4::Label::new(Some(title));
        t_lbl.add_css_class("nyx-nav-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);

        let q_tag = gtk4::Label::new(Some(&format!("{}", mode.pipewire_quantum())));
        q_tag.add_css_class("nyx-badge");
        q_tag.add_css_class("nyx-tabular");
        top.append(&t_lbl);
        top.append(&q_tag);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&d_lbl, 26);

        vbox.append(&top);
        vbox.append(&d_lbl);
        btn.set_child(Some(&vbox));

        if runtime.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
        mode_grid.attach(&btn, idx as i32, 0, 1, 1);
        mode_buttons.borrow_mut().push((mode, btn));
    }
    if runtime.read_only_mode {
        auto_switch.set_sensitive(false);
        auto_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    let perf_state = Rc::new(RefCell::new(initial.user_state.performance.clone()));
    let persist_perf: Rc<dyn Fn(Option<PerfMode>, Option<bool>)> = {
        let rt = runtime.clone();
        let perf_ref = Rc::clone(&perf_state);
        Rc::new(move |mode_opt, auto_opt| {
            if rt.read_only_mode {
                return;
            }
            let snap = {
                let mut g = perf_ref.borrow_mut();
                if let Some(m) = mode_opt {
                    g.mode = m.as_slug().to_string();
                    if m != PerfMode::Gaming {
                        g.work_mode = m.as_slug().to_string();
                    }
                }
                if let Some(a) = auto_opt {
                    g.auto_dynamic = a;
                }
                g.clone()
            };
            let lock = Arc::clone(&rt.perf_write_lock);
            let sock = rt.socket_path.clone();
            let orch = Arc::clone(&rt.perf_orchestrator);
            rt.tokio_rt.spawn(async move {
                let _guard = lock.lock().await;
                // Read-modify-write from disk so Domain 2 wallpaper gaming flags are never clobbered.
                let perf_path = state_root_dir().join("performance.json");
                let mut disk_cfg = selandia_sys::load_user_desktop_state().performance;
                let _ = &snap;
                if let Some(m) = mode_opt {
                    disk_cfg.mode = m.as_slug().to_string();
                    if m != PerfMode::Gaming {
                        disk_cfg.work_mode = m.as_slug().to_string();
                    }
                }
                if let Some(a) = auto_opt {
                    disk_cfg.auto_dynamic = a;
                }
                let _ = write_json_atomic(&perf_path, &disk_cfg);

                if let Some(target_mode) = mode_opt {
                    let ipc_ok = tokio::time::timeout(
                        Duration::from_millis(500),
                        IpcClient::send_oneshot(
                            &sock,
                            DaemonRequest::PerfSet {
                                mode: target_mode,
                                auto_enabled: auto_opt,
                            },
                        ),
                    )
                    .await
                    .is_ok_and(|r| r.is_ok());
                    if !ipc_ok {
                        let mut og = orch.lock().await;
                        if let Some(enabled) = auto_opt {
                            og.set_auto_enabled(enabled);
                        }
                        let _ = og.apply_mode(target_mode, false).await;
                    }
                } else if let Some(enabled) = auto_opt {
                    let ipc_ok = tokio::time::timeout(
                        Duration::from_millis(500),
                        IpcClient::send_oneshot(&sock, DaemonRequest::PerfSetAuto { enabled }),
                    )
                    .await
                    .is_ok_and(|r| r.is_ok());
                    if !ipc_ok {
                        orch.lock().await.set_auto_enabled(enabled);
                    }
                }
            });
        })
    };

    for (mode, btn) in mode_buttons.borrow().iter() {
        let target_mode = *mode;
        let rt = runtime.clone();
        let all_m = Rc::clone(&mode_buttons);
        let h_badge = hero_badge.clone();
        let auto_sw = auto_switch.clone();
        let save_perf = Rc::clone(&persist_perf);

        btn.connect_clicked(move |_| {
            for (m, b) in all_m.borrow().iter() {
                if *m == target_mode {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
            let (m_title, _, _) = perf_mode_copy(target_mode, loc);
            h_badge.set_text(&format_perf_hero_badge(m_title, auto_sw.is_active(), loc));

            if rt.read_only_mode {
                return;
            }
            save_perf(Some(target_mode), None);
        });
    }

    {
        let rt = runtime.clone();
        let h_badge = hero_badge.clone();
        let all_m = Rc::clone(&mode_buttons);
        let save_perf = Rc::clone(&persist_perf);
        auto_switch.connect_state_set(move |_, active| {
            let cur_mode = all_m
                .borrow()
                .iter()
                .find(|(_, b)| b.has_css_class("selected"))
                .map_or(PerfMode::Balanced, |(m, _)| *m);
            let (m_title, _, _) = perf_mode_copy(cur_mode, loc);
            h_badge.set_text(&format_perf_hero_badge(m_title, active, loc));

            if !rt.read_only_mode {
                save_perf(None, Some(active));
            }
            glib::Propagation::Proceed
        });
    }

    perf_body.append(&mode_grid);
    perf_card
}

fn build_cockpit_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    sensors_scroller: &gtk4::ScrolledWindow,
    loc: UiLocale,
) -> gtk4::Box {
    let (cockpit_card, cockpit_actions, cockpit_body) = build_section_card(
        tr(loc, "处理器与显卡实时监控", "Processor & GPU Live Telemetry"),
        Some(tr(
            loc,
            "实时展示 CPU、显卡以及系统内存与显存占用曲线，并探测 PCIe、ReBAR 与硬件加速支持深度。",
            "Real-time CPU, GPU, system memory, and VRAM telemetry alongside PCIe link, ReBAR, and acceleration capabilities.",
        )),
    );

    let has_init_telemetry = initial.telemetry.is_some();
    let has_init_gpu = initial
        .telemetry
        .as_ref()
        .and_then(|t| t.primary_gpu())
        .is_some();
    let sampler_badge = gtk4::Label::new(None);
    if has_init_telemetry {
        set_badge_state(
            &sampler_badge,
            BadgeKind::Ok,
            tr(loc, "实时监控中", "Live Telemetry"),
        );
    } else {
        set_badge_state(
            &sampler_badge,
            BadgeKind::Warn,
            tr(loc, "遥测不可用", "Telemetry Unavailable"),
        );
    }
    cockpit_actions.append(&sampler_badge);

    let dual_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let cpu_history: Rc<RefCell<VecDeque<f32>>> = Rc::new(RefCell::new(VecDeque::new()));
    let gpu_history: Rc<RefCell<VecDeque<f32>>> = Rc::new(RefCell::new(VecDeque::new()));

    // Left Pane: CPU
    let cpu_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    cpu_pane.add_css_class("nyx-subcard");
    let cpu_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cpu_name_lbl = gtk4::Label::new(Some(tr(loc, "处理器", "Processor")));
    cpu_name_lbl.add_css_class("nyx-nav-title");
    cpu_name_lbl.set_halign(gtk4::Align::Start);
    cpu_name_lbl.set_hexpand(true);
    configure_ellipsize(&cpu_name_lbl, 34);

    let cpu_big_lbl = gtk4::Label::new(Some("—"));
    cpu_big_lbl.add_css_class("nyx-metric-big");
    cpu_header.append(&cpu_name_lbl);
    cpu_header.append(&cpu_big_lbl);

    let cpu_spark = gtk4::DrawingArea::builder()
        .content_width(320)
        .content_height(88)
        .hexpand(true)
        .build();
    {
        let hist = Rc::clone(&cpu_history);
        let rt_d = runtime.clone();
        cpu_spark.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_d.theme_state.borrow();
            draw_smooth_sparkline(
                cr,
                f64::from(w),
                f64::from(h),
                &hist.borrow(),
                &cfg.resolved.roles.accent,
                &cfg.resolved.roles.surface_sunken,
            );
        });
    }

    let cpu_metrics_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cpu_temp_badge = gtk4::Label::new(Some("—"));
    cpu_temp_badge.add_css_class("nyx-badge");
    let cpu_freq_badge = gtk4::Label::new(Some("—"));
    cpu_freq_badge.add_css_class("nyx-badge");
    let cpu_cores_badge = gtk4::Label::new(Some("—"));
    cpu_cores_badge.add_css_class("nyx-badge");
    cpu_metrics_row.append(&cpu_temp_badge);
    cpu_metrics_row.append(&cpu_freq_badge);
    cpu_metrics_row.append(&cpu_cores_badge);

    let ram_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let ram_title = gtk4::Label::new(Some(tr(loc, "系统物理内存：", "System Memory:")));
    ram_title.add_css_class("nyx-caption");
    ram_title.set_halign(gtk4::Align::Start);
    ram_title.set_hexpand(true);
    let ram_val_lbl = gtk4::Label::new(Some("—"));
    ram_val_lbl.add_css_class("nyx-metric-sm");
    ram_hdr.append(&ram_title);
    ram_hdr.append(&ram_val_lbl);
    let ram_bar = gtk4::ProgressBar::new();
    ram_bar.add_css_class("nyx-meter");

    cpu_pane.append(&cpu_header);
    cpu_pane.append(&cpu_spark);
    cpu_pane.append(&ram_hdr);
    cpu_pane.append(&ram_bar);
    cpu_pane.append(&cpu_metrics_row);

    // Right Pane: GPU
    let gpu_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    gpu_pane.add_css_class("nyx-subcard");
    let gpu_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let gpu_name_lbl = gtk4::Label::new(Some(
        initial
            .telemetry
            .as_ref()
            .and_then(|t| t.primary_gpu())
            .map(|g| g.info.model_name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tr(loc, "显卡设备", "Graphics Processor")),
    ));
    gpu_name_lbl.add_css_class("nyx-nav-title");
    gpu_name_lbl.add_css_class("nyx-user-content");
    gpu_name_lbl.set_halign(gtk4::Align::Start);
    gpu_name_lbl.set_hexpand(true);
    configure_ellipsize(&gpu_name_lbl, 34);

    let gpu_big_lbl = gtk4::Label::new(Some("—"));
    gpu_big_lbl.add_css_class("nyx-metric-big");
    gpu_header.append(&gpu_name_lbl);
    gpu_header.append(&gpu_big_lbl);

    let gpu_spark = gtk4::DrawingArea::builder()
        .content_width(320)
        .content_height(88)
        .hexpand(true)
        .build();
    {
        let hist = Rc::clone(&gpu_history);
        let rt_d = runtime.clone();
        gpu_spark.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_d.theme_state.borrow();
            draw_smooth_sparkline(
                cr,
                f64::from(w),
                f64::from(h),
                &hist.borrow(),
                &cfg.resolved.roles.secondary,
                &cfg.resolved.roles.surface_sunken,
            );
        });
    }

    let vram_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let vram_title = gtk4::Label::new(Some(tr(loc, "VRAM 独立显存：", "VRAM Usage:")));
    vram_title.add_css_class("nyx-caption");
    vram_title.set_halign(gtk4::Align::Start);
    vram_title.set_hexpand(true);
    let vram_val_lbl = gtk4::Label::new(Some("—"));
    vram_val_lbl.add_css_class("nyx-metric-sm");
    vram_hdr.append(&vram_title);
    vram_hdr.append(&vram_val_lbl);
    let vram_bar = gtk4::ProgressBar::new();
    vram_bar.add_css_class("nyx-meter");
    vram_bar.add_css_class("secondary");

    let gpu_metrics_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let gpu_clock_badge = gtk4::Label::new(Some("—"));
    gpu_clock_badge.add_css_class("nyx-badge");
    let gpu_watts_badge = gtk4::Label::new(Some("—"));
    gpu_watts_badge.add_css_class("nyx-badge");
    let gpu_temps_badge = gtk4::Label::new(Some("—"));
    gpu_temps_badge.add_css_class("nyx-badge");
    let gpu_fan_badge = gtk4::Label::new(Some(if has_init_gpu {
        tr(loc, "0 转/分", "0 RPM")
    } else {
        tr(loc, "未检测到显卡", "No GPU")
    }));
    gpu_fan_badge.add_css_class("nyx-badge");
    if !has_init_gpu {
        gpu_fan_badge.add_css_class("nyx-badge-warn");
    }

    gpu_metrics_row.append(&gpu_clock_badge);
    gpu_metrics_row.append(&gpu_watts_badge);
    gpu_metrics_row.append(&gpu_temps_badge);
    gpu_metrics_row.append(&gpu_fan_badge);

    gpu_pane.append(&gpu_header);
    gpu_pane.append(&gpu_spark);
    gpu_pane.append(&vram_hdr);
    gpu_pane.append(&vram_bar);
    gpu_pane.append(&gpu_metrics_row);

    dual_grid.attach(&cpu_pane, 0, 0, 1, 1);
    dual_grid.attach(&gpu_pane, 1, 0, 1, 1);
    cockpit_body.append(&dual_grid);

    // Compact GPU Silicon, PCIe Link, ReBAR, VRAM, Vulkan & VA-API Acceleration Depth Strip
    let gpu_depth_strip = silicon_scx::build_gpu_depth_strip(runtime, coord, loc);
    cockpit_body.append(&gpu_depth_strip);

    // Redraw sparklines on theme switch
    {
        let cs = cpu_spark.downgrade();
        let gs = gpu_spark.downgrade();
        coord.on_theme_changed(move |_| {
            if let Some(c) = cs.upgrade() {
                c.queue_draw();
            }
            if let Some(g) = gs.upgrade() {
                g.queue_draw();
            }
        });
    }

    let apply_telemetry_ui: Rc<dyn Fn(&SystemTelemetrySnapshot)> = {
        let cpu_hist = Rc::clone(&cpu_history);
        let gpu_hist = Rc::clone(&gpu_history);
        let s_badge = sampler_badge.clone();
        let cpu_big = cpu_big_lbl;
        let cpu_temp = cpu_temp_badge;
        let cpu_freq = cpu_freq_badge;
        let cpu_cores = cpu_cores_badge;
        let cpu_sp = cpu_spark;
        let gpu_name = gpu_name_lbl;
        let gpu_big = gpu_big_lbl;
        let vram_val = vram_val_lbl;
        let vram_b = vram_bar;
        let gpu_clk = gpu_clock_badge;
        let gpu_w = gpu_watts_badge;
        let gpu_t = gpu_temps_badge;
        let gpu_f = gpu_fan_badge;
        let gpu_sp = gpu_spark;
        let ram_val = ram_val_lbl;
        let ram_b = ram_bar;

        Rc::new(move |snap: &SystemTelemetrySnapshot| {
            set_badge_state(
                &s_badge,
                BadgeKind::Ok,
                tr(loc, "实时监控中", "Live Telemetry"),
            );
            push_sample(&mut cpu_hist.borrow_mut(), snap.cpu.usage_percent);
            cpu_big.set_text(&format!("{:04.1}%", snap.cpu.usage_percent));
            if let Some(c) = snap.cpu.package_temp_c {
                cpu_temp.set_text(&format!("{c:.0}°C"));
            }
            cpu_freq.set_text(&format!("{}MHz", snap.cpu.cur_freq_mhz));
            cpu_cores.set_text(&match loc {
                UiLocale::ZhCn => format!("{} 线程", snap.cpu.per_core_percent.len()),
                UiLocale::EnUs => format!("{} Threads", snap.cpu.per_core_percent.len()),
            });
            cpu_sp.queue_draw();

            if let Some(gpu) = snap.primary_gpu() {
                if !gpu.info.model_name.trim().is_empty() {
                    gpu_name.set_text(gpu.info.model_name.trim());
                }
                push_sample(&mut gpu_hist.borrow_mut(), gpu.busy_percent);
                gpu_big.set_text(&format!("{:04.1}%", gpu.busy_percent));
                let frac = if gpu.vram_total_bytes > 0 {
                    (gpu.vram_used_bytes as f64 / gpu.vram_total_bytes as f64).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                vram_val.set_text(&format!(
                    "{} / {}",
                    format_bytes_compact(gpu.vram_used_bytes),
                    format_bytes_compact(gpu.vram_total_bytes)
                ));
                vram_b.set_fraction(frac);
                gpu_clk.set_text(&format!("{}MHz", gpu.act_freq_mhz));
                if let Some(w) = gpu.power_watts {
                    gpu_w.set_text(&format!("{w:.1}W"));
                }
                if let Some(t) = gpu.pkg_temp_c {
                    gpu_t.set_text(&format!("{t:.0}°C"));
                }
                if let Some(rpm) = gpu.fan_rpm {
                    set_badge_state(
                        &gpu_f,
                        BadgeKind::Neutral,
                        &match loc {
                            UiLocale::ZhCn => format!("{rpm} 转/分"),
                            UiLocale::EnUs => format!("{rpm} RPM"),
                        },
                    );
                } else {
                    set_badge_state(&gpu_f, BadgeKind::Neutral, "—");
                }
                gpu_sp.queue_draw();
            } else {
                set_badge_state(
                    &gpu_f,
                    BadgeKind::Warn,
                    tr(loc, "未检测到显卡", "No GPU"),
                );
            }

            ram_val.set_text(&format!(
                "{} / {}",
                format_bytes_compact(snap.memory.used_bytes),
                format_bytes_compact(snap.memory.total_bytes)
            ));
            ram_b.set_fraction(f64::from(snap.memory.usage_percent / 100.0).clamp(0.0, 1.0));
        })
    };

    if let Some(ref init_snap) = initial.telemetry {
        apply_telemetry_ui(init_snap);
    }

    if !runtime.read_only_mode {
        let scroller_weak = sensors_scroller.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let rt_timer = runtime.clone();
        let coord_timer = coord.clone();
        let expected_gen = coord.generation();
        let badge_timer = sampler_badge;
        let apply_timer = Rc::clone(&apply_telemetry_ui);

        glib::timeout_add_local(Duration::from_millis(1500), move || {
            let Some(sc) = scroller_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if coord_timer.generation() != expected_gen {
                return glib::ControlFlow::Break;
            }
            let domain_visible =
                sc.is_mapped() && *active_tab_ref.borrow() == StudioTab::PerformanceGaming;
            if !domain_visible {
                badge_timer.set_text(tr(loc, "后台已休眠", "Paused"));
                return glib::ControlFlow::Continue;
            }
            badge_timer.set_text(tr(loc, "实时监控中", "Live Telemetry"));
            let hw = Arc::clone(&rt_timer.hw_monitor);
            let apply_done = Rc::clone(&apply_timer);
            coord_timer.spawn_scoped(
                &rt_timer,
                async move {
                    tokio::task::spawn_blocking(move || {
                        hw.lock().ok().and_then(|mut g| {
                            g.get_or_insert_with(selandia_sys::HardwareMonitor::new)
                                .sample()
                                .ok()
                        })
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |snap_opt| {
                    if let Some(ref snap) = snap_opt {
                        apply_done(snap);
                    }
                },
            );
            glib::ControlFlow::Continue
        });
    }

    cockpit_card
}

fn build_power_timers_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (pwr_card, pwr_actions, pwr_body) = build_section_card(
        tr(loc, "空闲自动锁屏、息屏与休眠", "Idle Auto-Lock, Screen-Off & Suspend"),
        Some(tr(
            loc,
            "设置无操作状态下自动锁定会话、关闭显示器背光以及系统进入休眠的等待时长。",
            "Configure idle timeouts for automatic session lock, display power-off, and system suspend.",
        )),
    );

    let power_state = Rc::new(RefCell::new(initial.user_state.power));
    let pwr_badge = gtk4::Label::new(Some("power.json"));
    pwr_badge.add_css_class("nyx-badge");
    pwr_actions.append(&pwr_badge);

    let persist_power: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let p_ref = Rc::clone(&power_state);
        let badge = pwr_badge;
        Rc::new(move || {
            if rt.read_only_mode {
                return;
            }
            let snap = *p_ref.borrow();
            let lock = Arc::clone(&rt.perf_write_lock);
            let sock = rt.socket_path.clone();
            badge.set_text(tr(loc, "保存中…", "Saving..."));
            let badge_done = badge.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _guard = lock.lock().await;
                    let res = write_json_atomic(&state_root_dir().join("power.json"), &snap);
                    if res.is_ok() {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(400),
                            IpcClient::send_oneshot(&sock, DaemonRequest::ReloadPowerTimers),
                        )
                        .await;
                    }
                    res.map_err(|e| e.to_string())
                },
                move |res| match res {
                    Ok(()) => {
                        badge_done.set_text(tr(loc, "已保存", "Saved"));
                        badge_done.remove_css_class("nyx-badge-err");
                        badge_done.add_css_class("nyx-badge-ok");
                    }
                    Err(_) => {
                        badge_done.set_text(tr(loc, "保存失败", "Save Failed"));
                        badge_done.remove_css_class("nyx-badge-ok");
                        badge_done.add_css_class("nyx-badge-err");
                    }
                },
            );
        })
    };

    pwr_body.append(&build_timer_pill_row(
        tr(loc, "自动锁定屏幕：", "Auto-Lock Session:"),
        &[
            (5, "5分钟", "5 min"),
            (10, "10分钟", "10 min"),
            (15, "15分钟", "15 min"),
            (30, "30分钟", "30 min"),
        ],
        initial.user_state.power.lock_minutes,
        runtime.read_only_mode,
        loc,
        {
            let p_ref = Rc::clone(&power_state);
            let save = Rc::clone(&persist_power);
            move |mins| {
                p_ref.borrow_mut().lock_minutes = mins;
                save();
            }
        },
    ));

    pwr_body.append(&build_timer_pill_row(
        tr(loc, "自动关闭显示器：", "Turn Off Display:"),
        &[
            (10, "10分钟", "10 min"),
            (15, "15分钟", "15 min"),
            (30, "30分钟", "30 min"),
            (60, "60分钟", "60 min"),
        ],
        initial.user_state.power.screen_minutes,
        runtime.read_only_mode,
        loc,
        {
            let p_ref = Rc::clone(&power_state);
            let save = Rc::clone(&persist_power);
            move |mins| {
                p_ref.borrow_mut().screen_minutes = mins;
                save();
            }
        },
    ));

    pwr_body.append(&build_timer_pill_row(
        tr(loc, "自动休眠待机：", "System Suspend:"),
        &[
            (15, "15分钟", "15 min"),
            (30, "30分钟", "30 min"),
            (60, "60分钟", "60 min"),
            (0, "从不休眠", "Never"),
        ],
        initial.user_state.power.suspend_minutes,
        runtime.read_only_mode,
        loc,
        {
            let p_ref = Rc::clone(&power_state);
            let save = Rc::clone(&persist_power);
            move |mins| {
                p_ref.borrow_mut().suspend_minutes = mins;
                save();
            }
        },
    ));

    pwr_card
}

fn format_perf_hero_badge(mode_title: &str, auto_on: bool, locale: UiLocale) -> String {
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

fn build_timer_pill_row(
    label: &str,
    options: &[(u32, &'static str, &'static str)],
    current_val: u32,
    read_only_mode: bool,
    locale: UiLocale,
    on_select: impl Fn(u32) + 'static,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_width_chars(14);
    lbl.set_xalign(0.0);
    row.append(&lbl);

    let btns: Rc<RefCell<Vec<(u32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for &(mins, zh_t, en_t) in options {
        let b = make_pill_button(tr(locale, zh_t, en_t), mins == current_val);
        if read_only_mode {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        }
        row.append(&b);
        btns.borrow_mut().push((mins, b));
    }

    let cb = Rc::new(on_select);
    for (mins, btn) in btns.borrow().iter() {
        let target = *mins;
        let all_b = Rc::clone(&btns);
        let cb_c = Rc::clone(&cb);
        btn.connect_clicked(move |_| {
            for (m, b) in all_b.borrow().iter() {
                set_pill_active(b, *m == target);
            }
            cb_c(target);
        });
    }
    row
}

fn push_sample(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= SPARKLINE_LEN {
        buf.pop_front();
    }
    buf.push_back(val.clamp(0.0, 100.0));
}

fn draw_smooth_sparkline(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<f32>,
    stroke_rgb: &Rgb,
    sunken_rgb: &Rgb,
) {
    cr.set_source_rgba(
        f64::from(sunken_rgb.r) / 255.0,
        f64::from(sunken_rgb.g) / 255.0,
        f64::from(sunken_rgb.b) / 255.0,
        1.0,
    );
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    cr.set_source_rgba(0.55, 0.65, 0.75, 0.14);
    cr.set_line_width(1.0);
    for pct in [0.25, 0.50, 0.75] {
        let y = h * (1.0 - pct);
        cr.move_to(0.0, y);
        cr.line_to(w, y);
    }
    let _ = cr.stroke();

    if samples.len() < 2 {
        return;
    }

    let pad_top = 6.0;
    let pad_bot = 4.0;
    let usable_h = (h - pad_top - pad_bot).max(10.0);
    let step_x = w / ((samples.len() - 1) as f64);

    let pts: Vec<(f64, f64)> = samples
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = (i as f64) * step_x;
            let norm = (f64::from(v) / 100.0).clamp(0.02, 1.0);
            let y = pad_top + usable_h * (1.0 - norm);
            (x, y)
        })
        .collect();

    let sr = f64::from(stroke_rgb.r) / 255.0;
    let sg = f64::from(stroke_rgb.g) / 255.0;
    let sb = f64::from(stroke_rgb.b) / 255.0;

    let trace_curve = |ctx: &cairo::Context| {
        ctx.move_to(pts[0].0, pts[0].1);
        for i in 0..pts.len() - 1 {
            let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
            let p1 = pts[i];
            let p2 = pts[i + 1];
            let p3 = if i + 2 < pts.len() {
                pts[i + 2]
            } else {
                pts[i + 1]
            };

            let cp1x = p1.0 + (p2.0 - p0.0) / 6.0;
            let cp1y = (p1.1 + (p2.1 - p0.1) / 6.0).clamp(2.0, h - 2.0);
            let cp2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let cp2y = (p2.1 - (p3.1 - p1.1) / 6.0).clamp(2.0, h - 2.0);
            ctx.curve_to(cp1x, cp1y, cp2x, cp2y, p2.0, p2.1);
        }
    };

    let grad = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    grad.add_color_stop_rgba(0.0, sr, sg, sb, 0.42);
    grad.add_color_stop_rgba(1.0, sr, sg, sb, 0.03);

    cr.new_path();
    trace_curve(cr);
    cr.line_to(w, h);
    cr.line_to(0.0, h);
    cr.close_path();
    let _ = cr.set_source(&grad);
    let _ = cr.fill();

    cr.new_path();
    trace_curve(cr);
    cr.set_source_rgba(sr, sg, sb, 0.96);
    cr.set_line_width(2.0);
    let _ = cr.stroke();

    if let Some(&(lx, ly)) = pts.last() {
        cr.arc(lx - 2.0, ly, 3.2, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(sr, sg, sb, 1.0);
        let _ = cr.fill();
    }
}

fn format_perf_hero_desc(gpu_model: Option<&str>, loc: UiLocale) -> String {
    let trimmed = gpu_model.map(str::trim).filter(|s| !s.is_empty());
    match loc {
        UiLocale::ZhCn => {
            let gpu_label = trimmed
                .filter(|name| validate_single_language_copy(UiLocale::ZhCn, name).is_ok())
                .unwrap_or("独立显卡");
            format!(
                "统筹性能档位、sched_ext 调度与处理器调控，监控 {gpu_label}、全系统 hwmon 传感器、应用绑核、实时进程与 USB 电源策略。"
            )
        }
        UiLocale::EnUs => {
            let gpu_label = trimmed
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

#[cfg(test)]
mod tests {
    use selandia_design::validate_single_language_copy;

    use super::*;

    #[test]
    fn subtab_labels_and_hero_copy_pass_strict_single_language_rules() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for (slug, label, _icon) in subtab_labels(loc) {
                assert!(!slug.is_empty());
                assert_eq!(
                    validate_single_language_copy(loc, label),
                    Ok(()),
                    "subtab label failed ({loc:?}): {label:?}"
                );
            }
            for s in [
                tr(loc, "硬件调度、传感器与进程", "KERNEL, SILICON & HARDWARE"),
                tr(loc, "性能与硬件", "Performance & Hardware"),
            ] {
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
        }
    }

    #[test]
    fn format_perf_hero_badge_reflects_mode_and_auto_state_in_both_locales() {
        let zh_on = format_perf_hero_badge("游戏性能", true, UiLocale::ZhCn);
        assert_eq!(zh_on, "游戏性能 · 自动游戏：开启");
        let zh_off = format_perf_hero_badge("均衡模式", false, UiLocale::ZhCn);
        assert_eq!(zh_off, "均衡模式 · 自动游戏：关闭");

        let en_on = format_perf_hero_badge("Gaming", true, UiLocale::EnUs);
        assert_eq!(en_on, "Gaming · Auto-Gaming: On");
        let en_off = format_perf_hero_badge("Balanced", false, UiLocale::EnUs);
        assert_eq!(en_off, "Balanced · Auto-Gaming: Off");
    }

    #[test]
    fn perf_hero_desc_uses_dynamic_or_universal_gpu_label_and_passes_i18n() {
        for sample in [None, Some(""), Some("AMD Radeon RX 7900 XTX"), Some("Intel Arc B580")] {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let desc = format_perf_hero_desc(sample, loc);
                assert!(
                    validate_single_language_copy(loc, &desc).is_ok(),
                    "invalid hero desc for {sample:?} ({loc:?}): {desc}"
                );
            }
        }
        assert!(format_perf_hero_desc(None, UiLocale::ZhCn).contains("独立显卡"));
        assert!(format_perf_hero_desc(None, UiLocale::EnUs).contains("GPU"));
        assert!(
            format_perf_hero_desc(Some("AMD Radeon RX 7900 XTX"), UiLocale::EnUs)
                .contains("AMD Radeon RX 7900 XTX")
        );
    }
}
