//! Domain 6 — Performance, Gaming & Processes (`StudioTab::PerformanceGaming`):
//! - 4-Stage `PerfMode` + Auto-Gaming + `scx-scheds` / `GameMode` status
//! - CPU + GPU Cairo Smooth Sparklines + System RAM & ZRAM Swap meters
//! - Per-Application GPU Routing (`gpu_app_prefs.json` `Auto` / `dGPU` / `iGPU`)
//! - Live `/proc` Process & GPU Task Manager (`ProcessSampler` + UID-guarded `terminate_user_process`)
//! - Idle / Lock / Screen-Off / Suspend Power Timers (`power.json`)

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::{Rgb, contains_cjk, tr, validate_single_language_copy};
use selandia_ipc::{DaemonRequest, IpcClient, PerfMode, StudioTab, UiLocale};
use selandia_sys::{
    CpuCoreClass, CpuTopologyInfo, DesktopAppEntry, GpuLaunchMode, LogicalCpuInfo,
    MangoHudPosition, MangoHudPreset, ProcessDetailInfo, ProcessEntry, SystemTelemetrySnapshot,
    WaydroidAffinityOutcome, apply_cpu_affinity_to_pid, apply_cpu_affinity_to_pids,
    apply_mangohud_preset, apply_privileged_pids_cpu_affinity,
    apply_waydroid_container_cpu_affinity, detect_cpu_topology, format_linux_cpulist,
    inspect_process_detail, is_waydroid_container_desktop_id, parse_linux_cpulist,
    read_waydroid_effective_cpuset, set_cpu_affinity_pref, set_gpu_app_routing_pref,
    set_process_nice, state_root_dir, suspend_or_resume_process, terminate_user_process,
    waydroid_subapp_android_package,
};

use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, build_domain_hero,
    build_section_card, clear_box_children, confirm_destructive, configure_ellipsize,
    create_domain_scroller, make_pill_button, score_search_match, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::i18n_helpers::{
    format_bytes_compact, gpu_launch_mode_label, localize_process_label, perf_mode_copy,
};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

const SPARKLINE_LEN: usize = 48;

pub fn build_performance_gaming_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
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

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "硬件调度、游戏与进程", "PERFORMANCE, GAMING & TASKS"),
        tr(loc, "性能与游戏", "Performance & Gaming"),
        &hero_desc,
        &init_hero_badge,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: 4-Stage PerfMode + Auto-Gaming + `scx-scheds` / `GameMode` Status
    // ========================================================================
    let (perf_card, perf_actions, perf_body) = build_section_card(
        tr(loc, "四档性能模式与游戏调度", "Performance Profiles & Gaming Schedulers"),
        Some(tr(
            loc,
            "协同调节处理器能效策略、PipeWire 音频缓冲帧与 Niri VRR 可变刷新率。",
            "Synchronize processor energy preference, PipeWire low-latency quantum, and Niri VRR.",
        )),
    );
    coord.register_card("perf-modes", &scroller, &perf_card);

    let gs = &initial.gaming_sched;
    let sched_txt = match loc {
        UiLocale::ZhCn => format!(
            "sched_ext：{} · GameMode：{}",
            if gs.scx_scheds_installed { "已安装" } else { "标准内核调度" },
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
            if gs.scx_scheds_installed { "Installed" } else { "CFS/EEVDF" },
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
                let _ = write_json_atomic(&state_root_dir().join("performance.json"), &snap);

                if let Some(target_mode) = mode_opt {
                    let ipc_ok = tokio::time::timeout(
                        Duration::from_millis(500),
                        IpcClient::send_oneshot(&sock, DaemonRequest::PerfSet { mode: target_mode }),
                    )
                    .await
                    .is_ok_and(|r| r.is_ok());
                    if !ipc_ok {
                        let mut og = orch.lock().await;
                        let _ = og.apply_mode(target_mode, false).await;
                    }
                }
                if let Some(enabled) = auto_opt {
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
        let h_badge = hero_badge;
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
    page.append(&perf_card);

    // ========================================================================
    // Card 2: MangoHud 4-Preset Gaming HUD Switcher (`~/.config/MangoHud/MangoHud.conf`)
    // ========================================================================
    let (mh_card, mh_actions, mh_body) = build_section_card(
        tr(loc, "MangoHud 游戏性能浮层预设", "MangoHud Gaming Overlay Presets"),
        Some(tr(
            loc,
            "一键切换游戏内性能监控信息密度并原子写入 MangoHud.conf，保留自定义限帧与快捷键；运行中游戏按 Shift+F4 热重载、Shift+F12 开关显隐。",
            "Switch in-game overlay density and atomically save MangoHud.conf while preserving custom FPS limits and hotkeys (Shift+F4 reloads, Shift+F12 toggles).",
        )),
    );
    coord.register_card("perf-mangohud", &scroller, &mh_card);

    let mh_install_badge = gtk4::Label::new(None);
    if initial.mangohud.installed {
        set_badge_state(
            &mh_install_badge,
            BadgeKind::Ok,
            tr(loc, "MangoHud 已就绪", "MangoHud Ready"),
        );
    } else {
        set_badge_state(
            &mh_install_badge,
            BadgeKind::Warn,
            tr(loc, "未安装 MangoHud", "MangoHud Missing"),
        );
    }

    let mh_status_badge = gtk4::Label::new(None);
    set_badge_state(&mh_status_badge, BadgeKind::Neutral, "MangoHud.conf");
    mh_actions.append(&mh_install_badge);
    mh_actions.append(&mh_status_badge);

    let active_mh_preset = Rc::new(Cell::new(initial.mangohud.active_preset));
    let active_mh_pos = Rc::new(Cell::new(initial.mangohud.position));
    let preferred_pci_bdf: Option<String> = initial
        .mangohud
        .pci_dev
        .clone()
        .or_else(|| initial.telemetry.as_ref().and_then(|t| t.primary_gpu()).map(|g| g.info.pci_bdf.clone()));

    let mh_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let mh_buttons: Rc<RefCell<Vec<(MangoHudPreset, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));

    for (idx, preset) in MangoHudPreset::ALL.into_iter().enumerate() {
        let (title, tag, desc) = mangohud_preset_copy(preset, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-archetype-card");
        if preset == initial.mangohud.active_preset {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let t_lbl = gtk4::Label::new(Some(title));
        t_lbl.add_css_class("nyx-nav-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);

        let tag_lbl = gtk4::Label::new(Some(tag));
        tag_lbl.add_css_class("nyx-badge");
        tag_lbl.add_css_class("nyx-badge-accent");
        top.append(&t_lbl);
        top.append(&tag_lbl);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        d_lbl.set_xalign(0.0);
        d_lbl.set_wrap(true);

        vbox.append(&top);
        vbox.append(&d_lbl);
        btn.set_child(Some(&vbox));

        if runtime.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }

        mh_grid.attach(&btn, idx as i32, 0, 1, 1);
        mh_buttons.borrow_mut().push((preset, btn));
    }
    mh_body.append(&mh_grid);

    // Compact corner position selector + active GPU PCI target indicator
    let mh_footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pos_lbl = gtk4::Label::new(Some(tr(loc, "浮层角落位置：", "HUD Corner:")));
    pos_lbl.add_css_class("nyx-caption");
    pos_lbl.set_halign(gtk4::Align::Start);
    mh_footer.append(&pos_lbl);

    let mh_pos_buttons: Rc<RefCell<Vec<(MangoHudPosition, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for pos in MangoHudPosition::ALL {
        let b = make_pill_button(
            mangohud_position_label(pos, loc),
            pos == initial.mangohud.position,
        );
        if runtime.read_only_mode {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
        mh_footer.append(&b);
        mh_pos_buttons.borrow_mut().push((pos, b));
    }

    let mh_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    mh_spacer.set_hexpand(true);
    mh_footer.append(&mh_spacer);

    let pci_caption_txt = preferred_pci_bdf
        .as_deref()
        .map(|bdf| format!("pci_dev={bdf}"))
        .unwrap_or_default();
    let mh_pci_lbl = gtk4::Label::new(Some(&pci_caption_txt));
    mh_pci_lbl.add_css_class("nyx-caption");
    mh_pci_lbl.add_css_class("nyx-tabular");
    mh_pci_lbl.add_css_class("nyx-user-content");
    mh_pci_lbl.set_visible(!pci_caption_txt.is_empty());
    mh_footer.append(&mh_pci_lbl);
    mh_body.append(&mh_footer);

    let persist_mangohud: Rc<dyn Fn(MangoHudPreset, MangoHudPosition)> = {
        let rt = runtime.clone();
        let badge = mh_status_badge;
        let pci_lbl = mh_pci_lbl;
        let coord_c = coord.clone();
        let pref_pci = preferred_pci_bdf;
        Rc::new(move |preset, pos| {
            if rt.read_only_mode {
                return;
            }
            let lock = Arc::clone(&rt.perf_write_lock);
            let badge_done = badge.clone();
            let pci_done = pci_lbl.clone();
            let coord_done = coord_c.clone();
            let pci_bg = pref_pci.clone();
            set_badge_state(
                &badge,
                BadgeKind::Neutral,
                tr(loc, "写入中…", "Saving..."),
            );
            rt.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || {
                        apply_mangohud_preset(preset, pos, pci_bg.as_deref())
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(status) => {
                        let (title, _, _) = mangohud_preset_copy(status.active_preset, loc);
                        set_badge_state(
                            &badge_done,
                            BadgeKind::Ok,
                            tr(loc, "已应用", "Applied"),
                        );
                        if let Some(bdf) = status.pci_dev {
                            pci_done.set_text(&format!("pci_dev={bdf}"));
                            pci_done.set_visible(true);
                        }
                        let msg = match loc {
                            UiLocale::ZhCn => format!(
                                "已切换 MangoHud 预设：{title}（{}）",
                                mangohud_position_label(status.position, loc)
                            ),
                            UiLocale::EnUs => format!(
                                "Applied MangoHud preset: {title} ({})",
                                mangohud_position_label(status.position, loc)
                            ),
                        };
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        set_badge_state(
                            &badge_done,
                            BadgeKind::Err,
                            tr(loc, "写入失败", "Save Failed"),
                        );
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存 MangoHud 配置失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving MangoHud config: {err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
        })
    };

    for (preset, btn) in mh_buttons.borrow().iter() {
        let target_preset = *preset;
        let all_mh = Rc::clone(&mh_buttons);
        let cur_preset = Rc::clone(&active_mh_preset);
        let cur_pos = Rc::clone(&active_mh_pos);
        let save_mh = Rc::clone(&persist_mangohud);
        let read_only = runtime.read_only_mode;

        btn.connect_clicked(move |_| {
            if read_only {
                return;
            }
            cur_preset.set(target_preset);
            for (p, b) in all_mh.borrow().iter() {
                if *p == target_preset {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
            save_mh(target_preset, cur_pos.get());
        });
    }

    for (pos, btn) in mh_pos_buttons.borrow().iter() {
        let target_pos = *pos;
        let all_pos = Rc::clone(&mh_pos_buttons);
        let cur_preset = Rc::clone(&active_mh_preset);
        let cur_pos = Rc::clone(&active_mh_pos);
        let save_mh = Rc::clone(&persist_mangohud);
        let read_only = runtime.read_only_mode;

        btn.connect_clicked(move |_| {
            if read_only {
                return;
            }
            cur_pos.set(target_pos);
            for (p, b) in all_pos.borrow().iter() {
                set_pill_active(b, *p == target_pos);
            }
            save_mh(cur_preset.get(), target_pos);
        });
    }

    page.append(&mh_card);

    // ========================================================================
    // Card 3: Dual Cairo Sparkline Cockpit (CPU + GPU) + RAM/VRAM
    // ========================================================================
    let (cockpit_card, cockpit_actions, cockpit_body) = build_section_card(
        tr(loc, "处理器与显卡实时监控", "Processor & GPU Live Telemetry"),
        Some(tr(
            loc,
            "实时展示 CPU、独立显卡以及系统内存与显存占用曲线。",
            "Real-time CPU, GPU, system memory, and VRAM telemetry.",
        )),
    );
    coord.register_card("perf-cockpit", &scroller, &cockpit_card);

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

    // RAM bar inside CPU/Memory side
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
    page.append(&cockpit_card);

    // ========================================================================
    // Card 4: Per-Application GPU Routing & CPU Core Affinity (P / E / Hyper-Threading)
    // ========================================================================
    let (route_card, route_actions, route_body) = build_section_card(
        tr(
            loc,
            "应用级显卡路由与 CPU 核心绑定",
            "Per-Application GPU Routing & CPU Core Affinity",
        ),
        Some(tr(
            loc,
            "为已安装软件分配独显 (dGPU) / 核显 (iGPU) 并绑定运行 CPU 核心（子菜单自动识别分类 P 核、E 核与超线程），保存后自动作用于后续启动并实时同步到运行中进程。",
            "Assign dGPU/iGPU preferences and pin installed apps to specific CPU cores grouped by P-Cores, E-Cores, and Hyper-Threading; applies on launch and live to running processes.",
        )),
    );
    coord.register_card("perf-gpu-routing", &scroller, &route_card);

    let gpu_prefs_rc: Rc<RefCell<HashMap<String, GpuLaunchMode>>> =
        Rc::new(RefCell::new(initial.gpu_app_prefs.clone()));
    let cpu_prefs_rc: Rc<RefCell<HashMap<String, Vec<u32>>>> =
        Rc::new(RefCell::new(initial.cpu_affinity_prefs.clone()));
    let cpu_topo_rc: Rc<CpuTopologyInfo> = Rc::new(initial.cpu_topology.clone());

    let topo_badge_txt = format_cpu_topology_badge(&cpu_topo_rc, loc);
    let topo_badge = gtk4::Label::new(Some(&topo_badge_txt));
    topo_badge.add_css_class("nyx-badge");
    topo_badge.add_css_class("nyx-badge-accent");
    topo_badge.add_css_class("nyx-tabular");
    topo_badge.set_visible(!cpu_topo_rc.all_online_ids.is_empty());

    let route_badge = gtk4::Label::new(Some("gpu_app_prefs.json"));
    route_badge.add_css_class("nyx-badge");
    route_actions.append(&topo_badge);
    route_actions.append(&route_badge);

    let route_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索桌面应用程序名称以设置显卡路由或绑定 CPU 核心…",
            "Filter desktop applications to assign GPU routing or bind CPU cores...",
        ))
        .hexpand(true)
        .build();
    route_body.append(&route_search);

    let route_count_lbl = gtk4::Label::new(None);
    route_count_lbl.add_css_class("nyx-caption");
    route_count_lbl.set_halign(gtk4::Align::Start);
    route_body.append(&route_count_lbl);

    let route_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let route_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(240)
        .max_content_height(400)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&route_list_box)
        .build();
    route_body.append(&route_scroller);
    page.append(&route_card);

    let apps_catalog_rc: Rc<Vec<DesktopAppEntry>> = Rc::new(initial.desktop_apps.clone());
    let app_index_rc: Rc<DesktopAppIndex> = Rc::new(DesktopAppIndex::from_apps(&initial.desktop_apps));
    let rebuild_gpu_routing: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apps_ref = Rc::clone(&apps_catalog_rc);
        let idx_ref = Rc::clone(&app_index_rc);
        let prefs_ref = Rc::clone(&gpu_prefs_rc);
        let cpu_prefs_ref = Rc::clone(&cpu_prefs_rc);
        let topo_ref = Rc::clone(&cpu_topo_rc);
        let search_w = route_search.clone();
        let list_w = route_list_box;
        let count_w = route_count_lbl;
        let badge_w = route_badge;

        Rc::new(move || {
            clear_box_children(&list_w);
            let q = search_w.text().trim().to_lowercase();

            let total_all = apps_ref.len();
            let mut scored_apps: Vec<(u32, &DesktopAppEntry)> = apps_ref
                .iter()
                .filter_map(|app| {
                    let kw_joined = app.keywords.join(" ");
                    let score = score_search_match(
                        &q,
                        &[
                            &app.name_en,
                            app.name_zh.as_deref().unwrap_or(""),
                            &app.desktop_id,
                        ],
                        &[
                            app.generic_name.as_deref().unwrap_or(""),
                            app.comment_en.as_deref().unwrap_or(""),
                            app.comment_zh.as_deref().unwrap_or(""),
                            &app.exec_raw,
                            &kw_joined,
                        ],
                    )?;
                    Some((score, app))
                })
                .collect();
            if !q.is_empty() {
                scored_apps.sort_by(|a, b| {
                    b.0.cmp(&a.0).then_with(|| {
                        a.1.localized_name(loc.as_code())
                            .to_lowercase()
                            .cmp(&b.1.localized_name(loc.as_code()).to_lowercase())
                    })
                });
            }
            let matched_apps: Vec<&DesktopAppEntry> =
                scored_apps.into_iter().map(|(_, app)| app).collect();

            count_w.set_text(&match loc {
                UiLocale::ZhCn => {
                    if q.is_empty() {
                        format!("共显示全部 {total_all} 项已安装桌面应用")
                    } else {
                        format!("已筛选 {} / {total_all} 项匹配应用", matched_apps.len())
                    }
                }
                UiLocale::EnUs => {
                    if q.is_empty() {
                        format!("Showing all {total_all} installed desktop applications")
                    } else {
                        format!("Showing {} of {total_all} matching apps", matched_apps.len())
                    }
                }
            });

            if matched_apps.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未找到匹配的已安装桌面应用。",
                    "No matching installed desktop applications found.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            for app in matched_apps {
                let desktop_id = app.desktop_id.clone();
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");

                let icon_w = app_icon_widget(
                    app.icon.as_deref(),
                    "application-x-executable-symbolic",
                    24,
                );
                row.append(&icon_w);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                text_col.set_hexpand(true);
                let disp_title = app.localized_name(loc.as_code());
                let lbl = gtk4::Label::new(Some(disp_title));
                lbl.add_css_class("nyx-nav-title");
                lbl.add_css_class("nyx-user-content");
                lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&lbl, 30);

                let id_lbl = gtk4::Label::new(Some(&desktop_id));
                id_lbl.add_css_class("nyx-caption");
                id_lbl.add_css_class("nyx-user-content");
                id_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&id_lbl, 34);

                text_col.append(&lbl);
                text_col.append(&id_lbl);
                row.append(&text_col);

                let cur_mode = prefs_ref
                    .borrow()
                    .get(&desktop_id)
                    .copied()
                    .unwrap_or(GpuLaunchMode::Auto);

                let mode_btns: Rc<RefCell<Vec<(GpuLaunchMode, gtk4::Button)>>> =
                    Rc::new(RefCell::new(Vec::new()));
                for m in [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu] {
                    let b = make_pill_button(gpu_launch_mode_label(m, loc), m == cur_mode);
                    if rt.read_only_mode {
                        b.set_sensitive(false);
                        b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    }
                    row.append(&b);
                    mode_btns.borrow_mut().push((m, b));
                }

                for (m, btn) in mode_btns.borrow().iter() {
                    let target_m = *m;
                    let id_c = desktop_id.clone();
                    let prefs_c = Rc::clone(&prefs_ref);
                    let all_b = Rc::clone(&mode_btns);
                    let rt_c = rt.clone();
                    let badge_c = badge_w.clone();
                    let coord_done = coord_c.clone();

                    btn.connect_clicked(move |_| {
                        if rt_c.read_only_mode {
                            return;
                        }
                        for (mv, bv) in all_b.borrow().iter() {
                            set_pill_active(bv, *mv == target_m);
                        }
                        prefs_c.borrow_mut().insert(id_c.clone(), target_m);
                        let id_bg = id_c.clone();
                        let badge_fin = badge_c.clone();
                        let coord_fin = coord_done.clone();
                        rt_c.spawn_on_main(
                            async move {
                                let id_inner = id_bg.clone();
                                tokio::task::spawn_blocking(move || {
                                    set_gpu_app_routing_pref(&state_root_dir(), &id_inner, target_m)
                                        .map_err(|e| e.to_string())
                                })
                                .await
                                .map_err(|e| e.to_string())?
                                .map(|()| id_bg)
                            },
                            move |res| match res {
                                Ok(id) => {
                                    set_badge_state(&badge_fin, BadgeKind::Ok, &id);
                                    badge_fin.set_tooltip_text(Some(&id));
                                }
                                Err(err) => {
                                    set_badge_state(
                                        &badge_fin,
                                        BadgeKind::Err,
                                        tr(loc, "保存失败", "Save Failed"),
                                    );
                                    badge_fin.set_tooltip_text(Some(&err));
                                    coord_fin.toast(&match loc {
                                        UiLocale::ZhCn => format!("保存显卡分配失败：{err}"),
                                        UiLocale::EnUs => format!("Failed saving GPU routing: {err}"),
                                    });
                                }
                            },
                        );
                    });
                }

                // Per-App CPU Core Affinity Popover Submenu Button (P-Cores / E-Cores / Hyper-Threading)
                let cur_cpus = cpu_prefs_ref.borrow().get(&desktop_id).cloned();
                let cpu_btn_label = format_cpu_binding_button_label(
                    cur_cpus.as_deref(),
                    &topo_ref,
                    loc,
                );
                let cpu_menu_btn = gtk4::MenuButton::builder()
                    .label(&cpu_btn_label)
                    .valign(gtk4::Align::Center)
                    .build();
                cpu_menu_btn.add_css_class("nyx-cpu-menu");
                if cur_cpus.as_ref().is_some_and(|v| !v.is_empty()) {
                    cpu_menu_btn.add_css_class("active");
                }
                set_pointer(&cpu_menu_btn);
                if rt.read_only_mode {
                    cpu_menu_btn.set_sensitive(false);
                    cpu_menu_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    cpu_menu_btn.set_tooltip_text(Some(tr(
                        loc,
                        "打开 CPU 核心选择子菜单（按 P 核、E 核与超线程分类绑定）",
                        "Open CPU core selector submenu grouped by P-Cores, E-Cores, and Hyper-Threading",
                    )));
                }

                {
                    let app_owned = app.clone();
                    let cpu_prefs_c = Rc::clone(&cpu_prefs_ref);
                    let topo_c = Rc::clone(&topo_ref);
                    let idx_c = Rc::clone(&idx_ref);
                    let rt_c = rt.clone();
                    let badge_c = badge_w.clone();
                    let coord_done = coord_c.clone();

                    cpu_menu_btn.set_create_popup_func(move |mb| {
                        let pop = build_cpu_affinity_popover(
                            mb,
                            &app_owned,
                            &topo_c,
                            &cpu_prefs_c,
                            &idx_c,
                            &rt_c,
                            &badge_c,
                            &coord_done,
                            loc,
                        );
                        mb.set_popover(Some(&pop));
                    });
                }

                row.append(&cpu_menu_btn);
                list_w.append(&row);
            }
        })
    };
    rebuild_gpu_routing();
    {
        let reb = Rc::clone(&rebuild_gpu_routing);
        route_search.connect_search_changed(move |_| reb());
    }

    // ========================================================================
    // Card 4: Live Process & GPU Task Manager (Full Scrollable List + Icons)
    // ========================================================================
    let (proc_card, proc_actions, proc_body) = build_section_card(
        tr(loc, "实时进程与显卡任务管理器", "Live Process & GPU Task Manager"),
        Some(tr(
            loc,
            "完整浏览并搜索当前用户与系统进程（含应用图标、CPU、内存与 DRM 显卡占用），支持优先级调节、核心绑定、暂停恢复与安全终止。",
            "Browse and filter all user or system processes with app icons, CPU, RAM, and DRM GPU usage, plus priority, CPU pinning, pause/resume, and termination.",
        )),
    );
    coord.register_card("perf-processes", &scroller, &proc_card);

    let proc_sort = Rc::new(Cell::new(ProcSortMode::Cpu));
    let proc_scope = Rc::new(Cell::new(ProcScopeFilter::User));
    let proc_show_all = Rc::new(Cell::new(false));
    let all_procs_rc: Rc<RefCell<Vec<ProcessEntry>>> = Rc::new(RefCell::new(initial.top_cpu_procs.clone()));

    let btn_sort_cpu = make_pill_button(tr(loc, "按 CPU", "CPU"), true);
    let btn_sort_ram = make_pill_button(tr(loc, "按内存", "Memory"), false);
    let btn_sort_name = make_pill_button(tr(loc, "按名称", "Name"), false);
    let btn_live_refresh = gtk4::ToggleButton::with_label(tr(loc, "实时刷新", "Live 2s"));
    btn_live_refresh.add_css_class("nyx-pill-btn");
    btn_live_refresh.set_active(false);
    if runtime.read_only_mode {
        btn_live_refresh.set_sensitive(false);
        btn_live_refresh.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        set_pointer(&btn_live_refresh);
        btn_live_refresh.set_tooltip_text(Some(tr(
            loc,
            "每 2 秒自动采样并刷新进程列表（离开页面或操作菜单时自动暂停）",
            "Auto-refresh process list every 2 seconds (pauses when hidden or managing a process)",
        )));
    }
    let btn_proc_refresh = gtk4::Button::with_label(tr(loc, "刷新进程", "Refresh"));
    btn_proc_refresh.add_css_class("nyx-pill-btn");
    set_pointer(&btn_proc_refresh);

    proc_actions.append(&btn_sort_cpu);
    proc_actions.append(&btn_sort_ram);
    proc_actions.append(&btn_sort_name);
    proc_actions.append(&btn_live_refresh);
    proc_actions.append(&btn_proc_refresh);

    // Search + Scope filter bar
    let proc_toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let proc_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "按应用名、进程名、命令行或 PID 搜索进程…",
            "Search processes by app name, binary, cmdline, or PID...",
        ))
        .hexpand(true)
        .build();
    let btn_scope_user = make_pill_button(tr(loc, "用户进程", "User"), true);
    let btn_scope_all = make_pill_button(tr(loc, "全部进程", "All"), false);
    let btn_scope_gpu = make_pill_button(tr(loc, "仅显卡", "GPU Only"), false);
    proc_toolbar.append(&proc_search);
    proc_toolbar.append(&btn_scope_user);
    proc_toolbar.append(&btn_scope_all);
    proc_toolbar.append(&btn_scope_gpu);
    proc_body.append(&proc_toolbar);

    let proc_count_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let proc_count_lbl = gtk4::Label::new(None);
    proc_count_lbl.add_css_class("nyx-caption");
    proc_count_lbl.add_css_class("nyx-tabular");
    proc_count_lbl.set_halign(gtk4::Align::Start);
    proc_count_lbl.set_hexpand(true);
    let btn_proc_expand = make_pill_button(tr(loc, "展开全部", "Show All"), false);
    btn_proc_expand.set_visible(false);
    proc_count_bar.append(&proc_count_lbl);
    proc_count_bar.append(&btn_proc_expand);
    proc_body.append(&proc_count_bar);

    let proc_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let proc_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(340)
        .max_content_height(500)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&proc_list_box)
        .build();

    let proc_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "仅允许向当前登录用户所属进程发送控制与安全退出信号。",
        "Only processes owned by the active user UID can be controlled or terminated.",
    )));
    proc_status_lbl.add_css_class("nyx-caption");
    proc_status_lbl.set_halign(gtk4::Align::Start);

    proc_body.append(&proc_scroller);
    proc_body.append(&proc_status_lbl);
    page.append(&proc_card);

    let refresh_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
    let render_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
    let active_popovers: Rc<Cell<u32>> = Rc::new(Cell::new(0));
    let pending_live_render: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let refresh_in_flight: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let live_timer_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let render_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let procs_ref = Rc::clone(&all_procs_rc);
        let idx_ref = Rc::clone(&app_index_rc);
        let topo_ref = Rc::clone(&cpu_topo_rc);
        let sort_c = Rc::clone(&proc_sort);
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let search_w = proc_search.clone();
        let list_w = proc_list_box;
        let count_w = proc_count_lbl;
        let expand_w = btn_proc_expand.clone();
        let st_lbl = proc_status_lbl;
        let slot_r = Rc::clone(&refresh_procs_slot);
        let render_slot_r = Rc::clone(&render_procs_slot);
        let pop_cnt_r = Rc::clone(&active_popovers);
        let pend_r = Rc::clone(&pending_live_render);

        Rc::new(move || {
            let procs_guard = procs_ref.borrow();
            let q = search_w.text().trim().to_lowercase();
            let opts = ProcessViewOptions {
                scope: scope_c.get(),
                sort: sort_c.get(),
                query: &q,
                show_all: show_all_c.get(),
            };
            populate_process_rows(
                &list_w,
                &count_w,
                &expand_w,
                &procs_guard,
                &idx_ref,
                &topo_ref,
                &opts,
                &rt,
                &st_lbl,
                &coord_c,
                &slot_r,
                &render_slot_r,
                &pop_cnt_r,
                &pend_r,
                loc,
            );
        })
    };
    *render_procs_slot.borrow_mut() = Some(Rc::clone(&render_procs));

    render_procs();

    let refresh_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let procs_ref = Rc::clone(&all_procs_rc);
        let render_fn = Rc::clone(&render_procs);
        let in_flight = Rc::clone(&refresh_in_flight);
        let pop_cnt = Rc::clone(&active_popovers);
        let pend_render = Rc::clone(&pending_live_render);

        Rc::new(move || {
            if in_flight.replace(true) {
                return;
            }
            let sampler = Arc::clone(&rt.process_sampler);
            let procs_done = Rc::clone(&procs_ref);
            let render_done = Rc::clone(&render_fn);
            let flight_done = Rc::clone(&in_flight);
            let pop_done = Rc::clone(&pop_cnt);
            let pend_done = Rc::clone(&pend_render);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        sampler
                            .lock()
                            .ok()
                            .map(|mut s| {
                                s.get_or_insert_with(selandia_sys::ProcessSampler::new)
                                    .sample_all_processes()
                            })
                            .unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default()
                },
                move |procs| {
                    flight_done.set(false);
                    *procs_done.borrow_mut() = procs;
                    if pop_done.get() == 0 {
                        pend_done.set(false);
                        render_done();
                    } else {
                        pend_done.set(true);
                    }
                },
            );
        })
    };
    *refresh_procs_slot.borrow_mut() = Some(Rc::clone(&refresh_procs));

    {
        let render_fn = Rc::clone(&render_procs);
        proc_search.connect_search_changed(move |_| render_fn());
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu.clone();
        let b_ram = btn_sort_ram.clone();
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_cpu.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Cpu);
            set_pill_active(&b_cpu, true);
            set_pill_active(&b_ram, false);
            set_pill_active(&b_name, false);
            render_fn();
        });
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu.clone();
        let b_ram = btn_sort_ram.clone();
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_ram.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Ram);
            set_pill_active(&b_cpu, false);
            set_pill_active(&b_ram, true);
            set_pill_active(&b_name, false);
            render_fn();
        });
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu;
        let b_ram = btn_sort_ram;
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_name.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Name);
            set_pill_active(&b_cpu, false);
            set_pill_active(&b_ram, false);
            set_pill_active(&b_name, true);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user.clone();
        let b_a = btn_scope_all.clone();
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_user.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::User);
            show_all_c.set(false);
            set_pill_active(&b_u, true);
            set_pill_active(&b_a, false);
            set_pill_active(&b_g, false);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user.clone();
        let b_a = btn_scope_all.clone();
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_all.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::All);
            show_all_c.set(false);
            set_pill_active(&b_u, false);
            set_pill_active(&b_a, true);
            set_pill_active(&b_g, false);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user;
        let b_a = btn_scope_all;
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_gpu.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::GpuOnly);
            show_all_c.set(false);
            set_pill_active(&b_u, false);
            set_pill_active(&b_a, false);
            set_pill_active(&b_g, true);
            render_fn();
        });
    }
    {
        let show_all_c = Rc::clone(&proc_show_all);
        let render_fn = Rc::clone(&render_procs);
        btn_proc_expand.connect_clicked(move |_| {
            show_all_c.set(true);
            render_fn();
        });
    }
    {
        let ref_fn = Rc::clone(&refresh_procs);
        btn_proc_refresh.connect_clicked(move |_| ref_fn());
    }
    {
        let rt_t = runtime.clone();
        let coord_t = coord.clone();
        let scroller_w = scroller.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let timer_slot = Rc::clone(&live_timer_source);
        let ref_fn = Rc::clone(&refresh_procs);
        let pop_cnt = Rc::clone(&active_popovers);
        let in_flight = Rc::clone(&refresh_in_flight);
        let expected_gen = coord.generation();

        btn_live_refresh.connect_toggled(move |btn| {
            if let Some(id) = timer_slot.borrow_mut().take() {
                id.remove();
            }
            if !btn.is_active() {
                return;
            }
            if rt_t.read_only_mode {
                btn.set_active(false);
                return;
            }

            if scroller_w
                .upgrade()
                .is_some_and(|sc| sc.is_mapped() && sc.is_visible())
                && *active_tab_ref.borrow() == StudioTab::PerformanceGaming
                && pop_cnt.get() == 0
            {
                ref_fn();
            }

            let sc_cb = scroller_w.clone();
            let btn_cb = btn.downgrade();
            let rt_cb = rt_t.clone();
            let coord_cb = coord_t.clone();
            let tab_cb = Rc::clone(&active_tab_ref);
            let slot_cb = Rc::clone(&timer_slot);
            let ref_cb = Rc::clone(&ref_fn);
            let pop_cb = Rc::clone(&pop_cnt);
            let flight_cb = Rc::clone(&in_flight);

            let source_id = glib::timeout_add_local(Duration::from_secs(2), move || {
                let Some(sc) = sc_cb.upgrade() else {
                    *slot_cb.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                };
                let Some(toggle) = btn_cb.upgrade() else {
                    *slot_cb.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                };
                if coord_cb.generation() != expected_gen || !toggle.is_active() {
                    *slot_cb.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                }
                if rt_cb.read_only_mode
                    || !sc.is_mapped()
                    || !sc.is_visible()
                    || *tab_cb.borrow() != StudioTab::PerformanceGaming
                    || pop_cb.get() > 0
                    || flight_cb.get()
                {
                    return glib::ControlFlow::Continue;
                }
                ref_cb();
                glib::ControlFlow::Continue
            });
            *timer_slot.borrow_mut() = Some(source_id);
        });
    }
    {
        let timer_destroy = Rc::clone(&live_timer_source);
        scroller.connect_destroy(move |_| {
            if let Some(id) = timer_destroy.borrow_mut().take() {
                id.remove();
            }
        });
    }

    // ========================================================================
    // Card 5: Idle, Lock, Screen-Off & Suspend Power Timers (`power.json`)
    // ========================================================================
    let (pwr_card, pwr_actions, pwr_body) = build_section_card(
        tr(loc, "空闲自动锁屏、息屏与休眠", "Idle Auto-Lock, Screen-Off & Suspend"),
        Some(tr(
            loc,
            "设置无操作状态下自动锁定会话、关闭显示器背光以及系统进入休眠的等待时长。",
            "Configure idle timeouts for automatic session lock, display power-off, and system suspend.",
        )),
    );
    coord.register_card("perf-power-timers", &scroller, &pwr_card);

    let power_state = Rc::new(RefCell::new(initial.user_state.power));
    let pwr_badge = gtk4::Label::new(Some("power.json"));
    pwr_badge.add_css_class("nyx-badge");
    pwr_actions.append(&pwr_badge);

    let persist_power: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let p_ref = Rc::clone(&power_state);
        let badge = pwr_badge;
        Rc::new(move || {
            if rt.read_only_mode {
                return;
            }
            let snap = *p_ref.borrow();
            let lock = Arc::clone(&rt.perf_write_lock);
            let sock = rt.socket_path.clone();
            let reload_req = rt.theme_state.borrow().build_reload_theme_request();
            badge.set_text(tr(loc, "保存中…", "Saving..."));
            let badge_done = badge.clone();
            rt.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    let res = write_json_atomic(&state_root_dir().join("power.json"), &snap);
                    if res.is_ok() {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(400),
                            IpcClient::send_oneshot(&sock, reload_req),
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

    // Row 1: Auto-Lock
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

    // Row 2: Screen-Off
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

    // Row 3: Auto-Suspend (`0` = Never)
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

    page.append(&pwr_card);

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

    // Apply telemetry snapshot closure
    let apply_telemetry_ui: Rc<dyn Fn(&SystemTelemetrySnapshot)> = {
        let cpu_hist = Rc::clone(&cpu_history);
        let gpu_hist = Rc::clone(&gpu_history);
        let s_badge = sampler_badge.clone();
        let cpu_name = cpu_name_lbl;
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

        let _ = &cpu_name;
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
        let scroller_weak = scroller.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let rt_timer = runtime.clone();
        let badge_timer = sampler_badge;
        let apply_timer = Rc::clone(&apply_telemetry_ui);

        glib::timeout_add_local(Duration::from_millis(1500), move || {
            let Some(sc) = scroller_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let domain_visible =
                sc.is_mapped() && *active_tab_ref.borrow() == StudioTab::PerformanceGaming;
            if !domain_visible {
                badge_timer.set_text(tr(loc, "后台已休眠", "Paused"));
                return glib::ControlFlow::Continue;
            }
            badge_timer.set_text(tr(loc, "实时监控中", "Live Telemetry"));
            let hw = Arc::clone(&rt_timer.hw_monitor);
            let apply_done = Rc::clone(&apply_timer);
            rt_timer.spawn_on_main(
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

    scroller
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

type ProcRefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcSortMode {
    Cpu,
    Ram,
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcScopeFilter {
    User,
    All,
    GpuOnly,
}

struct ProcessViewOptions<'a> {
    scope: ProcScopeFilter,
    sort: ProcSortMode,
    query: &'a str,
    show_all: bool,
}

const DEFAULT_PROCESS_DISPLAY_CAP: usize = 160;

#[allow(clippy::too_many_arguments)]
fn populate_process_rows(
    container: &gtk4::Box,
    count_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    procs: &[ProcessEntry],
    app_index: &DesktopAppIndex,
    cpu_topo: &Rc<CpuTopologyInfo>,
    opts: &ProcessViewOptions<'_>,
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    refresh_slot: &ProcRefreshSlot,
    render_slot: &ProcRefreshSlot,
    active_popovers: &Rc<Cell<u32>>,
    pending_render: &Rc<Cell<bool>>,
    locale: UiLocale,
) {
    clear_box_children(container);
    if procs.is_empty() {
        count_lbl.set_text(tr(loc_or(locale), "当前暂无进程数据", "No process data"));
        expand_btn.set_visible(false);
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "点击刷新进程加载实时系统任务列表。",
            "Click Refresh to load active system processes.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let mut filtered: Vec<(u32, &ProcessEntry, Option<String>, Option<String>)> = procs
        .iter()
        .filter(|p| match opts.scope {
            ProcScopeFilter::User => p.owned_by_current_user,
            ProcScopeFilter::All => true,
            ProcScopeFilter::GpuOnly => p.uses_drm_gpu,
        })
        .filter_map(|p| {
            let (icon_spec, friendly) = app_index.resolve_for_process(p, locale);
            let pid_str = p.pid.to_string();
            let score = score_search_match(
                opts.query,
                &[
                    friendly.as_deref().unwrap_or(""),
                    &p.name,
                    &pid_str,
                ],
                &[&p.cmdline],
            )?;
            Some((score, p, icon_spec, friendly))
        })
        .collect();

    let searching = !opts.query.trim().is_empty();
    match opts.sort {
        ProcSortMode::Cpu => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| {
                    b.1.cpu_percent
                        .partial_cmp(&a.1.cpu_percent)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.1.rss_kib.cmp(&a.1.rss_kib))
                .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
        ProcSortMode::Ram => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| b.1.rss_kib.cmp(&a.1.rss_kib))
                    .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
        ProcSortMode::Name => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| {
                    let an = a.3.as_deref().unwrap_or(&a.1.name).to_ascii_lowercase();
                    let bn = b.3.as_deref().unwrap_or(&b.1.name).to_ascii_lowercase();
                    an.cmp(&bn)
                })
                .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
    }

    let hidden_other_scope = if searching && opts.scope != ProcScopeFilter::All {
        procs
            .iter()
            .filter(|p| match opts.scope {
                ProcScopeFilter::User => !p.owned_by_current_user,
                ProcScopeFilter::GpuOnly => !p.uses_drm_gpu,
                ProcScopeFilter::All => false,
            })
            .filter(|p| {
                let (_, friendly) = app_index.resolve_for_process(p, locale);
                let pid_str = p.pid.to_string();
                score_search_match(
                    opts.query,
                    &[friendly.as_deref().unwrap_or(""), &p.name, &pid_str],
                    &[&p.cmdline],
                )
                .is_some()
            })
            .count()
    } else {
        0
    };

    let total_matched = filtered.len();
    let total_all = procs.len();
    let limit = if opts.show_all || searching {
        total_matched
    } else {
        total_matched.min(DEFAULT_PROCESS_DISPLAY_CAP)
    };
    expand_btn.set_visible(total_matched > limit);

    count_lbl.set_text(&match locale {
        UiLocale::ZhCn => {
            if hidden_other_scope > 0 {
                format!(
                    "共显示 {total_matched} 个进程（另有 {hidden_other_scope} 个匹配项在「全部进程」中）"
                )
            } else if limit < total_matched {
                format!("显示前 {limit} / {total_matched} 个匹配进程（系统总计 {total_all} 个）")
            } else {
                format!("共显示 {total_matched} 个进程（系统总计 {total_all} 个）")
            }
        }
        UiLocale::EnUs => {
            if hidden_other_scope > 0 {
                format!(
                    "Showing {total_matched} processes ({hidden_other_scope} more matches under All)"
                )
            } else if limit < total_matched {
                format!("Showing {limit} of {total_matched} matching processes ({total_all} total)")
            } else {
                format!("Showing {total_matched} processes ({total_all} total)")
            }
        }
    });

    if filtered.is_empty() {
        let empty_msg = if hidden_other_scope > 0 {
            match locale {
                UiLocale::ZhCn => format!(
                    "当前筛选范围无匹配进程，但系统进程中另有 {hidden_other_scope} 个匹配项，点击「全部进程」即可查看。"
                ),
                UiLocale::EnUs => format!(
                    "No matches in this filter, but {hidden_other_scope} matching processes exist under All."
                ),
            }
        } else {
            tr(
                locale,
                "未找到符合筛选条件的进程。",
                "No processes match the current filter.",
            )
            .to_string()
        };
        let empty = gtk4::Label::new(Some(&empty_msg));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let self_pid = std::process::id() as i32;
    for (_, proc, icon_spec, friendly) in filtered.into_iter().take(limit) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let icon_w = app_icon_widget(
            icon_spec.as_deref(),
            "application-x-executable-symbolic",
            24,
        );
        row.append(&icon_w);

        let title_text = match friendly {
            Some(ref app_title)
                if !app_title.eq_ignore_ascii_case(proc.name.trim()) =>
            {
                format!("{app_title} ({})", proc.name.trim())
            }
            Some(app_title) => app_title,
            None => localize_process_label(&proc.name, &proc.cmdline, proc.pid, locale),
        };

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        info_col.add_css_class("nyx-user-content");
        info_col.set_hexpand(true);

        let name_lbl = gtk4::Label::new(Some(&title_text));
        name_lbl.add_css_class("nyx-nav-title");
        name_lbl.add_css_class("nyx-user-content");
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 34);
        info_col.append(&name_lbl);

        let cmd_clean = proc.cmdline.trim();
        if !cmd_clean.is_empty() && cmd_clean != title_text {
            let cmd_lbl = gtk4::Label::new(Some(cmd_clean));
            cmd_lbl.add_css_class("nyx-caption");
            cmd_lbl.add_css_class("nyx-user-content");
            cmd_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&cmd_lbl, 46);
            info_col.append(&cmd_lbl);
        }
        if !cmd_clean.is_empty() {
            info_col.set_tooltip_text(Some(cmd_clean));
        }
        row.append(&info_col);

        if proc.uses_drm_gpu {
            let gpu_pill = gtk4::Label::new(Some("DRM GPU"));
            gpu_pill.add_css_class("nyx-badge");
            gpu_pill.add_css_class("nyx-badge-accent");
            row.append(&gpu_pill);
        }

        let pid_pill = gtk4::Label::new(Some(&format!("PID {}", proc.pid)));
        pid_pill.add_css_class("nyx-badge");
        pid_pill.add_css_class("nyx-tabular");

        let cpu_pill = gtk4::Label::new(Some(&format!("CPU {:.1}%", proc.cpu_percent)));
        cpu_pill.add_css_class("nyx-badge");
        cpu_pill.add_css_class("nyx-tabular");

        let rss_pill = gtk4::Label::new(Some(&format_bytes_compact(proc.rss_kib * 1024)));
        rss_pill.add_css_class("nyx-badge");
        rss_pill.add_css_class("nyx-tabular");

        row.append(&pid_pill);
        row.append(&cpu_pill);
        row.append(&rss_pill);

        let is_user_controllable =
            proc.owned_by_current_user && proc.pid > 1 && proc.pid != self_pid;
        if is_user_controllable {
            let manage_btn = gtk4::MenuButton::builder()
                .label(tr(locale, "控制", "Manage"))
                .valign(gtk4::Align::Center)
                .build();
            manage_btn.add_css_class("nyx-cpu-menu");
            if rt.read_only_mode {
                manage_btn.set_sensitive(false);
                manage_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else {
                set_pointer(&manage_btn);
                manage_btn.set_tooltip_text(Some(tr(
                    locale,
                    "查看进程详情、调节优先级、绑定 CPU 核心或暂停/恢复",
                    "Inspect process details, adjust priority, pin CPU cores, or pause/resume",
                )));
                let proc_owned = proc.clone();
                let icon_owned = icon_spec.clone();
                let title_owned = title_text.clone();
                let topo_c = Rc::clone(cpu_topo);
                let rt_c = rt.clone();
                let st_c = status_lbl.clone();
                let coord_c = coord.clone();
                let ref_slot_c = Rc::clone(refresh_slot);
                let ren_slot_c = Rc::clone(render_slot);
                let pop_cnt_c = Rc::clone(active_popovers);
                let pend_c = Rc::clone(pending_render);

                manage_btn.set_create_popup_func(move |mb| {
                    let pop = build_process_manage_popover(
                        mb,
                        &proc_owned,
                        icon_owned.as_deref(),
                        &title_owned,
                        &topo_c,
                        &rt_c,
                        &st_c,
                        &coord_c,
                        &ref_slot_c,
                        &ren_slot_c,
                        &pop_cnt_c,
                        &pend_c,
                        locale,
                    );
                    mb.set_popover(Some(&pop));
                });
            }
            row.append(&manage_btn);
        }

        let can_kill = !rt.read_only_mode && is_user_controllable;
        let kill_btn = gtk4::Button::with_label(tr(locale, "结束进程", "Terminate"));
        kill_btn.add_css_class("nyx-action-danger");
        kill_btn.set_sensitive(can_kill);
        if rt.read_only_mode {
            kill_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else if can_kill {
            set_pointer(&kill_btn);
            let target_pid = proc.pid;
            let disp_name = localize_process_label(&proc.name, &proc.cmdline, target_pid, locale);
            let rt_c = rt.clone();
            let st_c = status_lbl.clone();
            let coord_c = coord.clone();
            let slot_c = Rc::clone(refresh_slot);
            kill_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                let heading = match locale {
                    UiLocale::ZhCn => format!("结束进程 {disp_name} (PID {target_pid})？"),
                    UiLocale::EnUs => format!("Terminate {disp_name} (PID {target_pid})?"),
                };
                let body = tr(
                    locale,
                    "将向该用户进程发送终止信号 (SIGTERM)，未保存的数据可能会丢失。",
                    "This sends SIGTERM to terminate the user process; unsaved work may be lost.",
                );
                let accept = tr(locale, "结束进程", "Terminate");
                let btn_confirm = btn.clone();
                let rt_bg = rt_c.clone();
                let st_done = st_c.clone();
                let coord_done = coord_c.clone();
                let slot_done = Rc::clone(&slot_c);
                confirm_destructive(Some(btn), &heading, body, accept, move || {
                    btn_confirm.set_sensitive(false);
                    let btn_fin = btn_confirm.clone();
                    let st_fin = st_done.clone();
                    let coord_fin = coord_done.clone();
                    let slot_fin = Rc::clone(&slot_done);
                    rt_bg.spawn_on_main(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                terminate_user_process(target_pid, false).map_err(|e| e.to_string())
                            })
                            .await
                            .map_err(|e| e.to_string())?
                        },
                        move |res| match res {
                            Ok(()) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => {
                                        format!("已向进程 PID {target_pid} 发送退出信号。")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Sent termination signal to PID {target_pid}.")
                                    }
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                if let Some(ref f) = *slot_fin.borrow() {
                                    f();
                                }
                            }
                            Err(err) => {
                                btn_fin.set_sensitive(true);
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("结束进程失败：{err}"),
                                    UiLocale::EnUs => format!("Failed terminating process: {err}"),
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                            }
                        },
                    );
                });
            });
        }
        row.append(&kill_btn);

        container.append(&row);
    }
}

fn format_nice_value(nice: i32) -> String {
    if nice > 0 {
        format!("+{nice}")
    } else {
        nice.to_string()
    }
}

fn process_priority_presets(locale: UiLocale) -> [(i32, &'static str); 4] {
    [
        (-5, tr(locale, "高优先 (-5)", "High (-5)")),
        (0, tr(locale, "标准 (0)", "Normal (0)")),
        (10, tr(locale, "后台 (+10)", "Background (+10)")),
        (19, tr(locale, "极低 (+19)", "Idle (+19)")),
    ]
}

fn build_process_affinity_presets(
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> Vec<(String, Vec<u32>)> {
    let mut presets = Vec::new();
    if !topo.all_online_ids.is_empty() {
        presets.push((
            tr(locale, "全部核心", "All Cores").to_string(),
            topo.all_online_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.p_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 P 核", "P-Cores").to_string(),
            topo.p_core_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.e_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 E 核", "E-Cores").to_string(),
            topo.e_core_ids.clone(),
        ));
    }
    if topo.has_smt {
        let phys = topo.physical_core_ids();
        if !phys.is_empty() && phys != topo.all_online_ids {
            presets.push((tr(locale, "物理核", "Physical").to_string(), phys));
        }
        if topo.is_hybrid && !topo.p_core_ids.is_empty() {
            let p_ht = topo.p_cores_with_ht_ids();
            if p_ht != topo.p_core_ids && p_ht != topo.all_online_ids {
                presets.push((tr(locale, "P 核 + 超线程", "P + HT").to_string(), p_ht));
            }
        }
    }
    presets
}

fn make_detail_kv_labels(key_text: &str, value_tabular: bool, user_content: bool) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key_text));
    k.add_css_class("nyx-caption");
    k.set_halign(gtk4::Align::Start);

    let v = gtk4::Label::new(Some("—"));
    v.add_css_class("nyx-caption");
    if value_tabular {
        v.add_css_class("nyx-tabular");
    }
    if user_content {
        v.add_css_class("nyx-user-content");
    }
    v.set_halign(gtk4::Align::Start);
    v.set_hexpand(true);
    (k, v)
}

type AffinityPresetButtons = Rc<RefCell<Vec<(String, Vec<u32>, gtk4::Button)>>>;

#[allow(clippy::too_many_arguments)]
fn build_process_manage_popover(
    menu_btn: &gtk4::MenuButton,
    proc: &ProcessEntry,
    icon_spec: Option<&str>,
    display_title: &str,
    topo: &Rc<CpuTopologyInfo>,
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    refresh_slot: &ProcRefreshSlot,
    render_slot: &ProcRefreshSlot,
    active_popovers: &Rc<Cell<u32>>,
    pending_render: &Rc<Cell<bool>>,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let dirty_flag = Rc::new(Cell::new(false));
    let counted = Rc::new(Cell::new(false));
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        popover.connect_show(move |_| {
            if !c_flag.replace(true) {
                cnt.set(cnt.get().saturating_add(1));
            }
        });
    }
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        let pend = Rc::clone(pending_render);
        let ren_slot = Rc::clone(render_slot);
        let ref_slot = Rc::clone(refresh_slot);
        let dirty = Rc::clone(&dirty_flag);
        popover.connect_closed(move |_| {
            if c_flag.replace(false) {
                cnt.set(cnt.get().saturating_sub(1));
            }
            if cnt.get() == 0 {
                if dirty.replace(false) {
                    if let Some(ref f) = *ref_slot.borrow() {
                        f();
                    }
                } else if pend.replace(false)
                    && let Some(ref f) = *ren_slot.borrow()
                {
                    f();
                }
            }
        });
    }
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        popover.connect_destroy(move |_| {
            if c_flag.replace(false) {
                cnt.set(cnt.get().saturating_sub(1));
            }
        });
    }

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nyx-cpu-popover-body");
    root.set_size_request(460, -1);

    // 1. Header: icon, app/process title, executable/cmdline subtitle & PID badge
    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(icon_spec, "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nyx-user-content");
    title_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(display_title));
    title_lbl.add_css_class("nyx-nav-title");
    title_lbl.add_css_class("nyx-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title_lbl, 30);

    let init_sub = if proc.cmdline.trim().is_empty() {
        proc.name.trim()
    } else {
        proc.cmdline.trim()
    };
    let sub_lbl = gtk4::Label::new(Some(init_sub));
    sub_lbl.add_css_class("nyx-caption");
    sub_lbl.add_css_class("nyx-user-content");
    sub_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sub_lbl, 42);
    title_col.append(&title_lbl);
    title_col.append(&sub_lbl);
    head.append(&title_col);

    let pid_badge = gtk4::Label::new(Some(&format!("PID {}", proc.pid)));
    pid_badge.add_css_class("nyx-badge");
    pid_badge.add_css_class("nyx-badge-accent");
    pid_badge.add_css_class("nyx-tabular");
    pid_badge.set_valign(gtk4::Align::Center);
    head.append(&pid_badge);
    root.append(&head);

    // 2. Compact Detail Telemetry Grid (lazily populated via `inspect_process_detail(pid)`)
    let detail_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    detail_card.add_css_class("nyx-subcard");

    let detail_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let detail_title = gtk4::Label::new(Some(tr(loc, "进程详情与内核拓扑", "Process Telemetry")));
    detail_title.add_css_class("nyx-nav-title");
    detail_title.set_halign(gtk4::Align::Start);
    detail_title.set_hexpand(true);

    let detail_badge = gtk4::Label::new(None);
    set_badge_state(
        &detail_badge,
        BadgeKind::Neutral,
        tr(loc, "读取中…", "Loading..."),
    );
    detail_head.append(&detail_title);
    detail_head.append(&detail_badge);
    detail_card.append(&detail_head);

    let detail_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(4)
        .hexpand(true)
        .build();

    let (pid_k, pid_val) = make_detail_kv_labels(tr(loc, "PID", "PID"), true, true);
    let (ppid_k, ppid_val) = make_detail_kv_labels(tr(loc, "父 PID", "Parent PID"), true, true);
    let (threads_k, threads_val) = make_detail_kv_labels(tr(loc, "线程数", "Threads"), true, true);
    let (nice_k, nice_val) = make_detail_kv_labels(tr(loc, "优先级", "Nice"), true, true);
    let (state_k, state_val) = make_detail_kv_labels(tr(loc, "进程状态", "State"), false, true);
    let (rss_k, rss_val) = make_detail_kv_labels(tr(loc, "物理内存", "Memory"), true, true);
    let (cpus_k, cpus_val) = make_detail_kv_labels(tr(loc, "允许核心", "Allowed CPUs"), true, true);
    let (cgroup_k, cgroup_val) = make_detail_kv_labels(tr(loc, "cgroup 路径", "cgroup Path"), false, true);
    configure_ellipsize(&cpus_val, 34);
    configure_ellipsize(&cgroup_val, 38);

    pid_val.set_text(&proc.pid.to_string());
    rss_val.set_text(&format_bytes_compact(proc.rss_kib * 1024));

    detail_grid.attach(&pid_k, 0, 0, 1, 1);
    detail_grid.attach(&pid_val, 1, 0, 1, 1);
    detail_grid.attach(&ppid_k, 2, 0, 1, 1);
    detail_grid.attach(&ppid_val, 3, 0, 1, 1);

    detail_grid.attach(&threads_k, 0, 1, 1, 1);
    detail_grid.attach(&threads_val, 1, 1, 1, 1);
    detail_grid.attach(&nice_k, 2, 1, 1, 1);
    detail_grid.attach(&nice_val, 3, 1, 1, 1);

    detail_grid.attach(&state_k, 0, 2, 1, 1);
    detail_grid.attach(&state_val, 1, 2, 1, 1);
    detail_grid.attach(&rss_k, 2, 2, 1, 1);
    detail_grid.attach(&rss_val, 3, 2, 1, 1);

    detail_grid.attach(&cpus_k, 0, 3, 1, 1);
    detail_grid.attach(&cpus_val, 1, 3, 3, 1);

    detail_grid.attach(&cgroup_k, 0, 4, 1, 1);
    detail_grid.attach(&cgroup_val, 1, 4, 3, 1);

    detail_card.append(&detail_grid);
    root.append(&detail_card);

    // 3. Process Priority Presets (-5 / 0 / +10 / +19)
    let prio_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    prio_card.add_css_class("nyx-subcard");
    let prio_title = gtk4::Label::new(Some(tr(loc, "进程优先级预设", "Process Priority Presets")));
    prio_title.add_css_class("nyx-nav-title");
    prio_title.set_halign(gtk4::Align::Start);
    prio_card.append(&prio_title);

    let prio_hint = gtk4::Label::new(Some(tr(
        loc,
        "降低优先级（+10 / +19）即时生效；提升至 -5 需管理员授权。",
        "Lowering priority (+10 / +19) applies immediately; -5 requires Polkit.",
    )));
    prio_hint.add_css_class("nyx-caption");
    prio_hint.set_halign(gtk4::Align::Start);
    prio_hint.set_xalign(0.0);
    prio_hint.set_wrap(true);
    prio_card.append(&prio_hint);

    let prio_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    let prio_btns: Rc<RefCell<Vec<(i32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for (nice_val_preset, lbl) in process_priority_presets(loc) {
        let b = make_pill_button(lbl, false);
        prio_row.insert(&b, -1);
        prio_btns.borrow_mut().push((nice_val_preset, b));
    }
    prio_card.append(&prio_row);
    root.append(&prio_card);

    // 4. Live CPU Core Affinity Presets (dynamically built from `detect_cpu_topology()`)
    let aff_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    aff_card.add_css_class("nyx-subcard");
    let aff_title = gtk4::Label::new(Some(tr(loc, "即时 CPU 绑核", "Live CPU Core Affinity")));
    aff_title.add_css_class("nyx-nav-title");
    aff_title.set_halign(gtk4::Align::Start);
    aff_card.append(&aff_title);

    let effective_topo = if topo.all_online_ids.is_empty() {
        detect_cpu_topology()
    } else {
        topo.as_ref().clone()
    };
    let aff_presets = build_process_affinity_presets(&effective_topo, loc);
    let aff_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(5)
        .hexpand(true)
        .build();
    let aff_btns: AffinityPresetButtons = Rc::new(RefCell::new(Vec::new()));
    for (label, cpus) in aff_presets {
        let b = make_pill_button(&label, false);
        aff_flow.insert(&b, -1);
        aff_btns.borrow_mut().push((label, cpus, b));
    }
    aff_card.append(&aff_flow);
    root.append(&aff_card);

    // 5. Process State Control: Pause (SIGSTOP), Resume (SIGCONT), Force Kill (SIGKILL)
    let state_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    state_card.add_css_class("nyx-subcard");
    let state_title = gtk4::Label::new(Some(tr(loc, "进程状态控制", "Process State Control")));
    state_title.add_css_class("nyx-nav-title");
    state_title.set_halign(gtk4::Align::Start);
    state_card.append(&state_title);

    let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pause_btn = make_pill_button(tr(loc, "暂停", "Pause (SIGSTOP)"), false);
    let resume_btn = make_pill_button(tr(loc, "恢复", "Resume (SIGCONT)"), false);
    let ctrl_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    ctrl_spacer.set_hexpand(true);
    let force_kill_btn = gtk4::Button::with_label(tr(loc, "强制终止", "Force Kill"));
    force_kill_btn.add_css_class("nyx-action-danger");
    set_pointer(&force_kill_btn);

    ctrl_row.append(&pause_btn);
    ctrl_row.append(&resume_btn);
    ctrl_row.append(&ctrl_spacer);
    ctrl_row.append(&force_kill_btn);
    state_card.append(&ctrl_row);
    root.append(&state_card);

    let pop_msg_lbl = gtk4::Label::new(None);
    pop_msg_lbl.add_css_class("nyx-caption");
    pop_msg_lbl.add_css_class("nyx-user-content");
    pop_msg_lbl.set_halign(gtk4::Align::Start);
    pop_msg_lbl.set_xalign(0.0);
    pop_msg_lbl.set_wrap(true);
    pop_msg_lbl.set_visible(false);
    root.append(&pop_msg_lbl);

    let target_pid = proc.pid;
    let disp_name = localize_process_label(&proc.name, &proc.cmdline, target_pid, loc);

    // Lazy detail loader & refresher
    let reload_detail: Rc<dyn Fn()> = {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let root_w = root.downgrade();
        let badge_w = detail_badge.clone();
        let sub_w = sub_lbl;
        let pid_w = pid_val;
        let ppid_w = ppid_val;
        let thr_w = threads_val;
        let nice_w = nice_val;
        let st_w = state_val;
        let rss_w = rss_val;
        let cpus_w = cpus_val;
        let cg_w = cgroup_val;
        let prio_b = Rc::clone(&prio_btns);
        let aff_b = Rc::clone(&aff_btns);
        let pause_w = pause_btn.clone();
        let resume_w = resume_btn.clone();

        Rc::new(move || {
            set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "读取中…", "Loading..."));
            let root_chk = root_w.clone();
            let badge_fin = badge_w.clone();
            let sub_fin = sub_w.clone();
            let pid_fin = pid_w.clone();
            let ppid_fin = ppid_w.clone();
            let thr_fin = thr_w.clone();
            let nice_fin = nice_w.clone();
            let st_fin = st_w.clone();
            let rss_fin = rss_w.clone();
            let cpus_fin = cpus_w.clone();
            let cg_fin = cg_w.clone();
            let prio_fin = Rc::clone(&prio_b);
            let aff_fin = Rc::clone(&aff_b);
            let pause_fin = pause_w.clone();
            let resume_fin = resume_w.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        inspect_process_detail(target_pid).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res: Result<ProcessDetailInfo, String>| {
                    if root_chk.upgrade().is_none() {
                        return;
                    }
                    match res {
                        Ok(info) => {
                            let is_stopped = info.state.trim_start().starts_with(['T', 't']);
                            if is_stopped {
                                set_badge_state(
                                    &badge_fin,
                                    BadgeKind::Warn,
                                    tr(loc, "已暂停", "Paused"),
                                );
                            } else {
                                set_badge_state(
                                    &badge_fin,
                                    BadgeKind::Ok,
                                    tr(loc, "运行中", "Active"),
                                );
                            }
                            set_pill_active(&pause_fin, is_stopped);
                            set_pill_active(&resume_fin, false);

                            if let Some(ref exe) = info.exe_path
                                && !exe.trim().is_empty()
                            {
                                sub_fin.set_text(exe);
                                sub_fin.set_tooltip_text(Some(exe));
                            } else if !info.cmdline.trim().is_empty() {
                                sub_fin.set_text(&info.cmdline);
                                sub_fin.set_tooltip_text(Some(&info.cmdline));
                            }

                            pid_fin.set_text(&info.pid.to_string());
                            ppid_fin.set_text(&info.ppid.to_string());
                            thr_fin.set_text(&info.threads.to_string());
                            nice_fin.set_text(&format_nice_value(info.nice));
                            st_fin.set_text(&info.state);
                            rss_fin.set_text(&format_bytes_compact(info.vm_rss_kib * 1024));

                            let cpus_txt = if info.cpus_allowed_list.is_empty() {
                                "—"
                            } else {
                                &info.cpus_allowed_list
                            };
                            cpus_fin.set_text(cpus_txt);
                            cpus_fin.set_tooltip_text(Some(cpus_txt));

                            let cg_txt = if info.cgroup_path.is_empty() {
                                "—"
                            } else {
                                &info.cgroup_path
                            };
                            cg_fin.set_text(cg_txt);
                            cg_fin.set_tooltip_text(Some(cg_txt));

                            for (preset_nice, b) in prio_fin.borrow().iter() {
                                set_pill_active(b, *preset_nice == info.nice);
                            }
                            let cur_cpus = parse_linux_cpulist(&info.cpus_allowed_list);
                            for (_, preset_cpus, b) in aff_fin.borrow().iter() {
                                set_pill_active(b, !cur_cpus.is_empty() && cur_cpus == *preset_cpus);
                            }
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_fin,
                                BadgeKind::Err,
                                tr(loc, "不可用", "Unavailable"),
                            );
                            st_fin.set_text(&err);
                        }
                    }
                },
            );
        })
    };

    reload_detail();

    // Wire Priority Presets
    for (preset_nice, btn) in prio_btns.borrow().iter() {
        let target_nice = *preset_nice;
        let mb_c = menu_btn.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);
        let ref_slot_c = Rc::clone(refresh_slot);
        let name_c = disp_name.clone();

        let run_renice = Rc::new(move || {
            if rt_c.read_only_mode {
                return;
            }
            if root_w.upgrade().is_some() {
                pop_msg_c.set_text(tr(loc, "正在设置进程优先级…", "Applying process priority..."));
                pop_msg_c.set_visible(true);
            }
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);
            let slot_fin = Rc::clone(&ref_slot_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    set_process_nice(target_pid, target_nice)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| match res {
                    Ok(()) => {
                        dirty_fin.set(true);
                        let nice_str = format_nice_value(target_nice);
                        let msg = match loc {
                            UiLocale::ZhCn => {
                                format!("已将进程 PID {target_pid} 优先级设为 {nice_str}。")
                            }
                            UiLocale::EnUs => {
                                format!("Set PID {target_pid} nice priority to {nice_str}.")
                            }
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                            reload_fin();
                        } else if let Some(ref f) = *slot_fin.borrow() {
                            f();
                        }
                    }
                    Err(err) => {
                        let msg = if err.contains("cancelled") {
                            tr(
                                loc,
                                "已取消 Polkit 授权，进程优先级未变更。",
                                "Polkit authentication cancelled; priority unchanged.",
                            )
                            .to_string()
                        } else {
                            match loc {
                                UiLocale::ZhCn => format!("调整进程优先级失败：{err}"),
                                UiLocale::EnUs => format!("Failed changing process priority: {err}"),
                            }
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                        }
                    }
                },
            );
        });

        btn.connect_clicked(move |_| {
            if target_nice < 0 {
                let heading = match loc {
                    UiLocale::ZhCn => format!(
                        "将进程 {name_c} (PID {target_pid}) 设为高优先 ({})？",
                        format_nice_value(target_nice)
                    ),
                    UiLocale::EnUs => format!(
                        "Boost {name_c} (PID {target_pid}) to high priority ({})?",
                        format_nice_value(target_nice)
                    ),
                };
                let body = tr(
                    loc,
                    "调高至负优先级数值需要通过 Polkit 管理员授权。",
                    "Setting a negative nice priority requires Polkit administrator authorization.",
                );
                let accept = tr(loc, "授权并应用", "Authorize & Apply");
                let exec_fn = Rc::clone(&run_renice);
                confirm_destructive(Some(&mb_c), &heading, body, accept, move || {
                    exec_fn();
                });
            } else {
                run_renice();
            }
        });
    }

    // Wire Live CPU Core Affinity Presets
    for (label, cpus, btn) in aff_btns.borrow().iter() {
        let lbl_c = label.clone();
        let cpus_c = cpus.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);

        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let cpus_bg = cpus_c.clone();
            let lbl_fin = lbl_c.clone();
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        apply_cpu_affinity_to_pid(target_pid, &cpus_bg).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(threads_ok) => {
                        dirty_fin.set(true);
                        let msg = match loc {
                            UiLocale::ZhCn => format!(
                                "已将进程 PID {target_pid} 绑定至 {lbl_fin}（作用于 {threads_ok} 个线程）。"
                            ),
                            UiLocale::EnUs => format!(
                                "Pinned PID {target_pid} to {lbl_fin} ({threads_ok} threads)."
                            ),
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                            reload_fin();
                        }
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("即时 CPU 绑核失败：{err}"),
                            UiLocale::EnUs => format!("Failed pinning CPU cores: {err}"),
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                        }
                    }
                },
            );
        });
    }

    // Wire Pause (`SIGSTOP`) & Resume (`SIGCONT`)
    for (btn_ref, suspend) in [(&pause_btn, true), (&resume_btn, false)] {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);

        btn_ref.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        suspend_or_resume_process(target_pid, suspend).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(()) => {
                        dirty_fin.set(true);
                        let msg = match (suspend, loc) {
                            (true, UiLocale::ZhCn) => format!("已暂停进程 PID {target_pid}。"),
                            (true, UiLocale::EnUs) => {
                                format!("Suspended PID {target_pid} (SIGSTOP).")
                            }
                            (false, UiLocale::ZhCn) => format!("已恢复进程 PID {target_pid}。"),
                            (false, UiLocale::EnUs) => {
                                format!("Resumed PID {target_pid} (SIGCONT).")
                            }
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                            reload_fin();
                        }
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("进程状态切换失败：{err}"),
                            UiLocale::EnUs => format!("Failed updating process state: {err}"),
                        };
                        st_fin.set_text(&msg);
                        coord_fin.toast(&msg);
                        if root_chk.upgrade().is_some() {
                            msg_fin.set_text(&msg);
                            msg_fin.set_visible(true);
                        }
                    }
                },
            );
        });
    }

    // Wire Force Kill (`SIGKILL` via `terminate_user_process(pid, true)` + `confirm_destructive`)
    {
        let mb_c = menu_btn.clone();
        let pop_w = popover.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let slot_c = Rc::clone(refresh_slot);
        let name_c = disp_name;

        force_kill_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let heading = match loc {
                UiLocale::ZhCn => format!("强制终止进程 {name_c} (PID {target_pid})？"),
                UiLocale::EnUs => format!("Force kill {name_c} (PID {target_pid})?"),
            };
            let body = tr(
                loc,
                "将立即向该用户进程发送不可捕获的强制终止信号，未保存数据将立即丢失。",
                "This sends SIGKILL to terminate the process immediately; unsaved data will be lost.",
            );
            let accept = tr(loc, "强制终止", "Force Kill");

            let pop_done = pop_w.clone();
            let rt_bg = rt_c.clone();
            let coord_done = coord_c.clone();
            let st_done = st_c.clone();
            let slot_done = Rc::clone(&slot_c);

            confirm_destructive(Some(&mb_c), &heading, body, accept, move || {
                pop_done.popdown();
                let coord_fin = coord_done.clone();
                let st_fin = st_done.clone();
                let slot_fin = Rc::clone(&slot_done);
                coord_done.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            terminate_user_process(target_pid, true).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| match res {
                        Ok(()) => {
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已向进程 PID {target_pid} 发送强制终止信号。")
                                }
                                UiLocale::EnUs => {
                                    format!("Force killed PID {target_pid} (SIGKILL).")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if let Some(ref f) = *slot_fin.borrow() {
                                f();
                            }
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("强制终止进程失败：{err}"),
                                UiLocale::EnUs => format!("Failed force killing process: {err}"),
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                        }
                    },
                );
            });
        });
    }

    popover.set_child(Some(&root));
    popover
}

#[inline]
fn loc_or(locale: UiLocale) -> UiLocale {
    locale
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

fn mangohud_preset_copy(
    preset: MangoHudPreset,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match preset {
        MangoHudPreset::Minimal => (
            tr(locale, "极简", "Minimal"),
            tr(locale, "仅帧率", "FPS Only"),
            tr(
                locale,
                "仅显示实时 FPS 数值，透明无底框，完全不遮挡画面。",
                "Real-time FPS counter only with transparent outline and zero clutter.",
            ),
        ),
        MangoHudPreset::Horizontal => (
            tr(locale, "横条", "Horizontal"),
            tr(locale, "基础信息", "Basic Bar"),
            tr(
                locale,
                "顶部单行横条展示帧率、帧时间、CPU/GPU 与显存内存占用。",
                "Compact single-row bar with FPS, frametime, CPU/GPU, VRAM & RAM.",
            ),
        ),
        MangoHudPreset::Detailed => (
            tr(locale, "详细", "Detailed"),
            tr(locale, "常用监控", "Detailed"),
            tr(
                locale,
                "纵向面板含 1% 低帧、帧时间曲线、温度频率功耗、驱动与 Wine/GameMode。",
                "Vertical HUD with 1% lows, frametime graph, temps, clocks, power & Wine/GameMode.",
            ),
        ),
        MangoHudPreset::Full => (
            tr(locale, "完整", "Full"),
            tr(locale, "全部信息", "All Metrics"),
            tr(
                locale,
                "完整诊断视图，启用全核心负载柱、直方图、进程内存、磁盘网络与版本时钟。",
                "Full diagnostic suite with per-core bars, histogram, process memory, IO, network & clock.",
            ),
        ),
    }
}

fn mangohud_position_label(pos: MangoHudPosition, locale: UiLocale) -> &'static str {
    match pos {
        MangoHudPosition::TopLeft => tr(locale, "左上", "Top Left"),
        MangoHudPosition::TopRight => tr(locale, "右上", "Top Right"),
        MangoHudPosition::BottomLeft => tr(locale, "左下", "Bottom Left"),
        MangoHudPosition::BottomRight => tr(locale, "右下", "Bottom Right"),
    }
}

fn format_cpu_topology_badge(topo: &CpuTopologyInfo, locale: UiLocale) -> String {
    let p = topo.p_core_ids.len();
    let e = topo.e_core_ids.len();
    let ht = topo.ht_thread_ids.len();
    match locale {
        UiLocale::ZhCn => {
            if topo.is_hybrid && topo.has_smt {
                format!("{p} P 核 · {e} E 核 · {ht} 超线程")
            } else if topo.is_hybrid {
                format!("{p} P 核 · {e} E 核")
            } else if topo.has_smt {
                format!("{p} 物理核 · {ht} 超线程")
            } else {
                format!("{} 物理核", topo.all_online_ids.len())
            }
        }
        UiLocale::EnUs => {
            if topo.is_hybrid && topo.has_smt {
                format!("{p} P · {e} E · {ht} HT")
            } else if topo.is_hybrid {
                format!("{p} P-Cores · {e} E-Cores")
            } else if topo.has_smt {
                format!("{p} Physical · {ht} HT")
            } else {
                format!("{} Cores", topo.all_online_ids.len())
            }
        }
    }
}

fn format_cpu_binding_button_label(
    bound: Option<&[u32]>,
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> String {
    let Some(cpus) = bound.filter(|v| !v.is_empty()) else {
        return tr(locale, "CPU：自动", "CPU: Auto").to_string();
    };
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    if !topo.all_online_ids.is_empty() && sorted == topo.all_online_ids {
        return tr(locale, "CPU：自动", "CPU: Auto").to_string();
    }
    let compact = format_linux_cpulist(&sorted);

    if !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        return match locale {
            UiLocale::ZhCn => format!("P 核 ({compact})"),
            UiLocale::EnUs => format!("P-Cores ({compact})"),
        };
    }
    if !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
        return match locale {
            UiLocale::ZhCn => format!("E 核 ({compact})"),
            UiLocale::EnUs => format!("E-Cores ({compact})"),
        };
    }
    if topo.has_smt && !topo.ht_thread_ids.is_empty() && sorted == topo.ht_thread_ids {
        return match locale {
            UiLocale::ZhCn => format!("超线程 ({compact})"),
            UiLocale::EnUs => format!("HT ({compact})"),
        };
    }
    if topo.has_smt && !topo.p_core_ids.is_empty() && sorted == topo.p_cores_with_ht_ids() {
        return format!("P+HT ({compact})");
    }
    if topo.has_smt && sorted == topo.physical_core_ids() {
        return match locale {
            UiLocale::ZhCn => format!("物理核 ({})", sorted.len()),
            UiLocale::EnUs => format!("Physical ({})", sorted.len()),
        };
    }
    if compact.len() <= 11 {
        match locale {
            UiLocale::ZhCn => format!("CPU：{compact}"),
            UiLocale::EnUs => format!("CPU: {compact}"),
        }
    } else {
        match locale {
            UiLocale::ZhCn => format!("CPU：{} 核", sorted.len()),
            UiLocale::EnUs => format!("CPU: {} cores", sorted.len()),
        }
    }
}

fn format_freq_ghz(khz_opt: Option<u32>) -> Option<String> {
    let khz = khz_opt?;
    if khz == 0 {
        return None;
    }
    Some(format!("{:.1} GHz", f64::from(khz) / 1_000_000.0))
}

type CpuSelectionFn = Rc<dyn Fn(&[u32])>;

#[allow(clippy::too_many_arguments)]
fn build_cpu_affinity_popover(
    menu_btn: &gtk4::MenuButton,
    app: &DesktopAppEntry,
    topo: &Rc<CpuTopologyInfo>,
    cpu_prefs: &Rc<RefCell<HashMap<String, Vec<u32>>>>,
    app_index: &Rc<DesktopAppIndex>,
    rt: &StudioRuntime,
    card_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nyx-cpu-popover-body");
    root.set_size_request(470, -1);

    // 1. Header: App icon, title, CPU model & live selected counter
    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nyx-user-content");
    title_col.set_hexpand(true);
    let app_title = app.localized_name(loc.as_code()).to_string();
    let app_lbl = gtk4::Label::new(Some(&app_title));
    app_lbl.add_css_class("nyx-nav-title");
    app_lbl.add_css_class("nyx-user-content");
    app_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&app_lbl, 28);

    let model_lbl = gtk4::Label::new(Some(&topo.model_name));
    model_lbl.add_css_class("nyx-caption");
    model_lbl.add_css_class("nyx-user-content");
    model_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&model_lbl, 38);
    title_col.append(&app_lbl);
    title_col.append(&model_lbl);
    head.append(&title_col);

    let sel_badge = gtk4::Label::new(None);
    sel_badge.add_css_class("nyx-badge");
    sel_badge.add_css_class("nyx-badge-accent");
    sel_badge.add_css_class("nyx-tabular");
    sel_badge.set_valign(gtk4::Align::Center);
    head.append(&sel_badge);
    root.append(&head);

    let is_waydroid_container = is_waydroid_container_desktop_id(&app.desktop_id);
    let waydroid_subapp_pkg = waydroid_subapp_android_package(&app.desktop_id);
    if is_waydroid_container {
        let live_eff = read_waydroid_effective_cpuset();
        let note_txt = match (loc, live_eff.as_deref()) {
            (UiLocale::ZhCn, Some(eff)) => format!(
                "Waydroid 容器通过 Polkit 实时写入 cgroup cpuset（当前内核生效：{eff}）并持久化到 LXC 配置，覆盖容器内全部安卓进程。"
            ),
            (UiLocale::ZhCn, None) => {
                "Waydroid 容器通过 Polkit 写入 LXC cpuset 配置，启动后对容器内全部安卓进程生效。"
                    .to_string()
            }
            (UiLocale::EnUs, Some(eff)) => format!(
                "Waydroid container updates live cgroup cpuset (currently {eff}) and LXC config via Polkit for all Android processes."
            ),
            (UiLocale::EnUs, None) => {
                "Waydroid container persists LXC cpuset via Polkit for all Android processes on next start."
                    .to_string()
            }
        };
        let note_lbl = gtk4::Label::new(Some(&note_txt));
        note_lbl.add_css_class("nyx-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
    } else if waydroid_subapp_pkg.is_some() {
        let note_lbl = gtk4::Label::new(Some(tr(
            loc,
            "Waydroid 安卓子应用：保存将通过 Polkit 实时绑定当前运行中的安卓进程；若需所有安卓应用持久运行于指定核心，请直接为 Waydroid 容器绑核。",
            "Waydroid Android app: pins live processes via Polkit; to persist across all Android launches, pin the main Waydroid container entry.",
        )));
        note_lbl.add_css_class("nyx-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
    }

    // Initial selection set: saved binding or all online CPUs (Auto)
    let initial_selected: HashSet<u32> = cpu_prefs
        .borrow()
        .get(&app.desktop_id)
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().copied().collect())
        .unwrap_or_else(|| topo.all_online_ids.iter().copied().collect());
    let selected_rc: Rc<RefCell<HashSet<u32>>> = Rc::new(RefCell::new(initial_selected));
    let toggles_rc: Rc<RefCell<Vec<(u32, gtk4::ToggleButton)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let syncing = Rc::new(Cell::new(false));

    let total_online = topo.all_online_ids.len();
    let update_sel_badge: Rc<dyn Fn()> = {
        let sel_r = Rc::clone(&selected_rc);
        let badge_w = sel_badge.clone();
        Rc::new(move || {
            let cnt = sel_r.borrow().len();
            badge_w.set_text(&match loc {
                UiLocale::ZhCn => format!("已选 {cnt} / {total_online} 核"),
                UiLocale::EnUs => format!("{cnt} / {total_online} CPUs"),
            });
        })
    };

    let apply_selection_set: CpuSelectionFn = {
        let sel_r = Rc::clone(&selected_rc);
        let togs_r = Rc::clone(&toggles_rc);
        let sync_flag = Rc::clone(&syncing);
        let upd_badge = Rc::clone(&update_sel_badge);
        Rc::new(move |ids: &[u32]| {
            let new_set: HashSet<u32> = ids.iter().copied().collect();
            *sel_r.borrow_mut() = new_set.clone();
            sync_flag.set(true);
            for (cpu_id, tb) in togs_r.borrow().iter() {
                tb.set_active(new_set.contains(cpu_id));
            }
            sync_flag.set(false);
            upd_badge();
        })
    };

    // 2. Quick Preset Row
    let quick_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();

    let add_quick_btn = |label: &str, ids: Vec<u32>| {
        let b = make_pill_button(label, false);
        let apply_fn = Rc::clone(&apply_selection_set);
        b.connect_clicked(move |_| apply_fn(&ids));
        quick_flow.insert(&b, -1);
    };

    add_quick_btn(
        tr(loc, "全选（自动）", "All (Auto)"),
        topo.all_online_ids.clone(),
    );
    if !topo.p_core_ids.is_empty() {
        add_quick_btn(tr(loc, "仅 P 核", "P-Cores Only"), topo.p_core_ids.clone());
    }
    if !topo.e_core_ids.is_empty() {
        add_quick_btn(tr(loc, "仅 E 核", "E-Cores Only"), topo.e_core_ids.clone());
    }
    if topo.has_smt && !topo.p_core_ids.is_empty() {
        add_quick_btn(
            tr(loc, "P 核 + 超线程", "P + HT"),
            topo.p_cores_with_ht_ids(),
        );
    }
    if topo.has_smt {
        add_quick_btn(
            tr(loc, "仅物理核", "Physical Only"),
            topo.physical_core_ids(),
        );
        add_quick_btn(
            tr(loc, "仅超线程", "HT Only"),
            topo.ht_thread_ids.clone(),
        );
    }
    add_quick_btn(tr(loc, "清空勾选", "Clear"), Vec::new());
    root.append(&quick_flow);

    // 3. Categorized Core Sections: P-Cores, E-Cores, Hyper-Threading (SMT)
    let sections_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    let p_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::Performance)
        .collect();
    let e_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::Efficiency)
        .collect();
    let ht_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::HyperThread)
        .collect();

    let p_freq = p_cpus
        .iter()
        .filter_map(|c| c.max_freq_khz)
        .max()
        .and_then(|f| format_freq_ghz(Some(f)));
    let e_freq = e_cpus
        .iter()
        .filter_map(|c| c.max_freq_khz)
        .max()
        .and_then(|f| format_freq_ghz(Some(f)));

    let p_badge = match (loc, p_freq.as_deref()) {
        (UiLocale::ZhCn, Some(f)) => format!("{} 核 · {f}", p_cpus.len()),
        (UiLocale::ZhCn, None) => format!("{} 核", p_cpus.len()),
        (UiLocale::EnUs, Some(f)) => format!("{} Cores · {f}", p_cpus.len()),
        (UiLocale::EnUs, None) => format!("{} Cores", p_cpus.len()),
    };
    let e_badge = match (loc, e_freq.as_deref()) {
        (UiLocale::ZhCn, Some(f)) => format!("{} 核 · {f}", e_cpus.len()),
        (UiLocale::ZhCn, None) => format!("{} 核", e_cpus.len()),
        (UiLocale::EnUs, Some(f)) => format!("{} Cores · {f}", e_cpus.len()),
        (UiLocale::EnUs, None) => format!("{} Cores", e_cpus.len()),
    };
    let ht_badge = match loc {
        UiLocale::ZhCn => format!("{} 逻辑核", ht_cpus.len()),
        UiLocale::EnUs => format!("{} Threads", ht_cpus.len()),
    };

    let build_core_group = |title: &str,
                            badge_txt: &str,
                            badge_kind: BadgeKind,
                            group_cpus: &[&LogicalCpuInfo],
                            empty_msg: &str| {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nyx-subcard");

        let g_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let g_title = gtk4::Label::new(Some(title));
        g_title.add_css_class("nyx-nav-title");
        g_title.set_halign(gtk4::Align::Start);
        g_title.set_hexpand(true);

        let g_badge = gtk4::Label::new(None);
        set_badge_state(&g_badge, badge_kind, badge_txt);
        g_badge.add_css_class("nyx-tabular");
        g_head.append(&g_title);
        g_head.append(&g_badge);

        if !group_cpus.is_empty() {
            let group_ids: Vec<u32> = group_cpus.iter().map(|c| c.cpu_id).collect();
            let toggle_group_btn = make_pill_button(tr(loc, "全选/取消", "Toggle All"), false);
            let sel_r = Rc::clone(&selected_rc);
            let togs_r = Rc::clone(&toggles_rc);
            let sync_flag = Rc::clone(&syncing);
            let upd_badge = Rc::clone(&update_sel_badge);
            toggle_group_btn.connect_clicked(move |_| {
                let all_checked = {
                    let s = sel_r.borrow();
                    group_ids.iter().all(|id| s.contains(id))
                };
                {
                    let mut s = sel_r.borrow_mut();
                    for &id in &group_ids {
                        if all_checked {
                            s.remove(&id);
                        } else {
                            s.insert(id);
                        }
                    }
                }
                let snap = sel_r.borrow().clone();
                sync_flag.set(true);
                for (cid, tb) in togs_r.borrow().iter() {
                    if group_ids.contains(cid) {
                        tb.set_active(snap.contains(cid));
                    }
                }
                sync_flag.set(false);
                upd_badge();
            });
            g_head.append(&toggle_group_btn);
        }
        card.append(&g_head);

        if group_cpus.is_empty() {
            let empty = gtk4::Label::new(Some(empty_msg));
            empty.add_css_class("nyx-caption");
            empty.set_halign(gtk4::Align::Start);
            empty.set_wrap(true);
            card.append(&empty);
            return card;
        }

        let grid = gtk4::Grid::builder()
            .column_spacing(6)
            .row_spacing(6)
            .column_homogeneous(true)
            .hexpand(true)
            .build();
        let cols: usize = 4;
        for (idx, info) in group_cpus.iter().enumerate() {
            let chip_lbl = match info.class {
                CpuCoreClass::Performance | CpuCoreClass::Efficiency => {
                    format!("CPU {}", info.cpu_id)
                }
                CpuCoreClass::HyperThread => {
                    let parent_tag = if info.parent_is_efficiency { "E" } else { "P" };
                    format!("CPU {} ({}{})", info.cpu_id, parent_tag, info.sibling_primary_cpu)
                }
            };
            let tb = gtk4::ToggleButton::with_label(&chip_lbl);
            tb.add_css_class("nyx-pill-btn");
            tb.add_css_class("nyx-tabular");
            tb.set_active(selected_rc.borrow().contains(&info.cpu_id));
            set_pointer(&tb);

            let freq_tip = format_freq_ghz(info.max_freq_khz).unwrap_or_default();
            let tip = match (info.class, loc) {
                (CpuCoreClass::Performance, UiLocale::ZhCn) => format!(
                    "P 核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Performance, UiLocale::EnUs) => format!(
                    "P-Core primary · Logical CPU {} · Core #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Efficiency, UiLocale::ZhCn) => format!(
                    "E 核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Efficiency, UiLocale::EnUs) => format!(
                    "E-Core primary · Logical CPU {} · Core #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::HyperThread, UiLocale::ZhCn) => format!(
                    "超线程 SMT 逻辑核 · CPU {}（共享 CPU {} 物理核）{}",
                    info.cpu_id, info.sibling_primary_cpu, freq_tip
                ),
                (CpuCoreClass::HyperThread, UiLocale::EnUs) => format!(
                    "Hyper-Threading SMT · CPU {} (sibling of CPU {}) {}",
                    info.cpu_id, info.sibling_primary_cpu, freq_tip
                ),
            };
            tb.set_tooltip_text(Some(tip.trim()));

            let cpu_id = info.cpu_id;
            let sel_r = Rc::clone(&selected_rc);
            let sync_flag = Rc::clone(&syncing);
            let upd_badge = Rc::clone(&update_sel_badge);
            tb.connect_toggled(move |b| {
                if sync_flag.get() {
                    return;
                }
                if b.is_active() {
                    sel_r.borrow_mut().insert(cpu_id);
                } else {
                    sel_r.borrow_mut().remove(&cpu_id);
                }
                upd_badge();
            });

            toggles_rc.borrow_mut().push((cpu_id, tb.clone()));
            grid.attach(&tb, (idx % cols) as i32, (idx / cols) as i32, 1, 1);
        }
        card.append(&grid);
        card
    };

    sections_box.append(&build_core_group(
        if topo.is_hybrid {
            tr(loc, "P 核（性能核心）", "P-Cores (Performance)")
        } else {
            tr(loc, "P 核 / 物理主核", "P-Cores / Primary Physical")
        },
        &p_badge,
        BadgeKind::Accent,
        &p_cpus,
        tr(loc, "未检测到在线性能核心。", "No online performance cores detected."),
    ));
    sections_box.append(&build_core_group(
        tr(loc, "E 核（能效核心）", "E-Cores (Efficiency)"),
        &e_badge,
        if e_cpus.is_empty() {
            BadgeKind::Neutral
        } else {
            BadgeKind::Ok
        },
        &e_cpus,
        tr(
            loc,
            "当前处理器无独立 E 核（非混合大小核架构）。",
            "No separate E-Cores on this processor (homogeneous architecture).",
        ),
    ));
    sections_box.append(&build_core_group(
        tr(loc, "超线程（SMT 逻辑核）", "Hyper-Threading (SMT)"),
        &ht_badge,
        if ht_cpus.is_empty() {
            BadgeKind::Neutral
        } else {
            BadgeKind::Warn
        },
        &ht_cpus,
        tr(
            loc,
            "当前处理器未启用超线程（全部为独立物理核心）。",
            "Hyper-Threading / SMT is not present or disabled on this processor.",
        ),
    ));

    update_sel_badge();

    let core_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(330)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&sections_box)
        .build();
    root.append(&core_scroller);

    // 4. Footer actions: Reset to Auto + Apply & Save
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let reset_btn = make_pill_button(tr(loc, "恢复自动", "Reset to Auto"), false);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let apply_btn = gtk4::Button::with_label(tr(loc, "应用并保存", "Apply & Save"));
    apply_btn.add_css_class("nyx-action-primary");
    set_pointer(&apply_btn);

    footer.append(&reset_btn);
    footer.append(&spacer);
    footer.append(&apply_btn);
    root.append(&footer);

    enum CpuCommitReport {
        Native {
            saved: Option<Vec<u32>>,
            procs_ok: usize,
            threads_ok: usize,
        },
        WaydroidContainer {
            saved: Option<Vec<u32>>,
            outcome: WaydroidAffinityOutcome,
            host_procs_ok: usize,
        },
        WaydroidSubapp {
            saved: Option<Vec<u32>>,
            pinned_procs: usize,
        },
    }

    let commit_binding: Rc<dyn Fn(Option<Vec<u32>>)> = {
        let mb_w = menu_btn.clone();
        let pop_w = popover.clone();
        let desktop_id = app.desktop_id.clone();
        let app_name = app_title.clone();
        let prefs_r = Rc::clone(cpu_prefs);
        let topo_r = Rc::clone(topo);
        let idx_r = Rc::clone(app_index);
        let rt_c = rt.clone();
        let badge_c = card_badge.clone();
        let coord_c = coord.clone();
        let subapp_pkg_c = waydroid_subapp_pkg;

        Rc::new(move |new_cpus_opt: Option<Vec<u32>>| {
            if rt_c.read_only_mode {
                return;
            }
            let effective_opt = new_cpus_opt.and_then(|mut list| {
                list.sort_unstable();
                list.dedup();
                if list.is_empty()
                    || (!topo_r.all_online_ids.is_empty() && list == topo_r.all_online_ids)
                {
                    None
                } else {
                    Some(list)
                }
            });

            pop_w.popdown();
            set_badge_state(
                &badge_c,
                BadgeKind::Neutral,
                tr(loc, "应用中…", "Applying..."),
            );

            // Persist `cpu_affinity_prefs.json` + live-apply (Polkit cgroup v2 cpuset for Waydroid!)
            let id_bg = desktop_id.clone();
            let app_bg = app_name.clone();
            let idx_bg = (*idx_r).clone();
            let live_target_cpus = effective_opt
                .clone()
                .unwrap_or_else(|| topo_r.all_online_ids.clone());
            let save_opt = effective_opt;
            let subapp_bg = subapp_pkg_c.clone();
            let mb_fin = mb_w.clone();
            let prefs_fin = Rc::clone(&prefs_r);
            let topo_fin = Rc::clone(&topo_r);
            let id_fin = desktop_id.clone();
            let badge_fin = badge_c.clone();
            let coord_fin = coord_c.clone();
            let lock = Arc::clone(&rt_c.perf_write_lock);

            rt_c.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || -> Result<CpuCommitReport, String> {
                        if is_waydroid_container {
                            let outcome =
                                apply_waydroid_container_cpu_affinity(save_opt.as_deref())
                                    .map_err(|e| e.to_string())?;
                            set_cpu_affinity_pref(&state_root_dir(), &id_bg, save_opt.as_deref())
                                .map_err(|e| e.to_string())?;

                            let mut sampler = selandia_sys::ProcessSampler::new();
                            let running = sampler.sample_all_processes();
                            let host_pids: Vec<i32> = running
                                .iter()
                                .filter(|p| {
                                    p.owned_by_current_user
                                        && idx_bg.resolve_desktop_id_for_process(p)
                                            == Some(id_bg.as_str())
                                })
                                .map(|p| p.pid)
                                .collect();
                            let (host_procs_ok, _) =
                                if !host_pids.is_empty() && !live_target_cpus.is_empty() {
                                    apply_cpu_affinity_to_pids(&host_pids, &live_target_cpus)
                                } else {
                                    (0, 0)
                                };
                            return Ok(CpuCommitReport::WaydroidContainer {
                                saved: save_opt,
                                outcome,
                                host_procs_ok,
                            });
                        }

                        if let Some(ref android_pkg) = subapp_bg {
                            let mut sampler = selandia_sys::ProcessSampler::new();
                            let running = sampler.sample_all_processes();
                            let pkg_lower = android_pkg.to_ascii_lowercase();
                            let matched_pids: Vec<i32> = running
                                .iter()
                                .filter(|p| {
                                    let first = p
                                        .cmdline
                                        .split_whitespace()
                                        .next()
                                        .unwrap_or("")
                                        .to_ascii_lowercase();
                                    first == pkg_lower
                                        || first.starts_with(&format!("{pkg_lower}:"))
                                        || idx_bg.resolve_desktop_id_for_process(p)
                                            == Some(id_bg.as_str())
                                })
                                .map(|p| p.pid)
                                .collect();
                            let pinned_procs = if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                apply_privileged_pids_cpu_affinity(&matched_pids, &live_target_cpus)
                                    .map_err(|e| e.to_string())?
                            } else {
                                0
                            };
                            set_cpu_affinity_pref(&state_root_dir(), &id_bg, save_opt.as_deref())
                                .map_err(|e| e.to_string())?;
                            return Ok(CpuCommitReport::WaydroidSubapp {
                                saved: save_opt,
                                pinned_procs,
                            });
                        }

                        set_cpu_affinity_pref(&state_root_dir(), &id_bg, save_opt.as_deref())
                            .map_err(|e| e.to_string())?;

                        let mut sampler = selandia_sys::ProcessSampler::new();
                        let running = sampler.sample_all_processes();
                        let matched_pids: Vec<i32> = running
                            .iter()
                            .filter(|p| {
                                p.owned_by_current_user
                                    && idx_bg.resolve_desktop_id_for_process(p) == Some(id_bg.as_str())
                            })
                            .map(|p| p.pid)
                            .collect();
                        let (procs_ok, threads_ok) = if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                            apply_cpu_affinity_to_pids(&matched_pids, &live_target_cpus)
                        } else {
                            (0, 0)
                        };
                        Ok(CpuCommitReport::Native {
                            saved: save_opt,
                            procs_ok,
                            threads_ok,
                        })
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(report) => {
                        let saved_ref = match &report {
                            CpuCommitReport::Native { saved, .. }
                            | CpuCommitReport::WaydroidContainer { saved, .. }
                            | CpuCommitReport::WaydroidSubapp { saved, .. } => saved.as_deref(),
                        };
                        match saved_ref {
                            Some(list) => {
                                prefs_fin.borrow_mut().insert(id_fin.clone(), list.to_vec());
                                mb_fin.add_css_class("active");
                            }
                            None => {
                                prefs_fin.borrow_mut().remove(&id_fin);
                                mb_fin.remove_css_class("active");
                            }
                        }
                        let new_lbl = format_cpu_binding_button_label(saved_ref, &topo_fin, loc);
                        mb_fin.set_label(&new_lbl);

                        set_badge_state(&badge_fin, BadgeKind::Ok, "cpu_affinity_prefs.json");

                        let msg = match report {
                            CpuCommitReport::WaydroidContainer {
                                saved,
                                outcome,
                                host_procs_ok,
                            } => {
                                let eff = outcome.effective_cpuset.as_deref().unwrap_or("LXC");
                                let total_p = outcome.container_procs + host_procs_ok;
                                match (saved, loc) {
                                    (Some(list), UiLocale::ZhCn) => format!(
                                        "Waydroid 容器已切至核心 {}（cgroup 实效：{eff}，覆盖 {total_p} 个容器与会话进程并已持久化）",
                                        format_linux_cpulist(&list)
                                    ),
                                    (None, UiLocale::ZhCn) => format!(
                                        "Waydroid 容器已恢复自动调度（cgroup 实效：{eff}，共 {total_p} 个进程）"
                                    ),
                                    (Some(list), UiLocale::EnUs) => format!(
                                        "Waydroid container pinned to CPUs {} (cgroup effective: {eff}, {total_p} processes persisted)",
                                        format_linux_cpulist(&list)
                                    ),
                                    (None, UiLocale::EnUs) => format!(
                                        "Waydroid container reset to automatic scheduling (cgroup effective: {eff})"
                                    ),
                                }
                            }
                            CpuCommitReport::WaydroidSubapp {
                                saved,
                                pinned_procs,
                            } => match (saved, pinned_procs, loc) {
                                (Some(list), n, UiLocale::ZhCn) if n > 0 => format!(
                                    "已通过 Polkit 将运行中的 {app_bg}（{n} 个安卓进程）绑定到核心 {}",
                                    format_linux_cpulist(&list)
                                ),
                                (Some(list), _, UiLocale::ZhCn) => format!(
                                    "已保存 {app_bg} 核心 {}（当前未运行；建议为 Waydroid 容器统一绑核以覆盖所有安卓应用）",
                                    format_linux_cpulist(&list)
                                ),
                                (None, _, UiLocale::ZhCn) => {
                                    format!("已恢复 {app_bg} 为自动核心调度")
                                }
                                (Some(list), n, UiLocale::EnUs) if n > 0 => format!(
                                    "Pinned live {app_bg} ({n} Android processes) to CPUs {} via Polkit",
                                    format_linux_cpulist(&list)
                                ),
                                (Some(list), _, UiLocale::EnUs) => format!(
                                    "Saved CPU binding {} for {app_bg} (not currently running; pin Waydroid container for persistent Android defaults)",
                                    format_linux_cpulist(&list)
                                ),
                                (None, _, UiLocale::EnUs) => {
                                    format!("Reset {app_bg} to automatic CPU scheduling")
                                }
                            },
                            CpuCommitReport::Native {
                                saved,
                                procs_ok,
                                threads_ok,
                            } => match (saved, procs_ok, loc) {
                                (Some(list), n, UiLocale::ZhCn) if n > 0 => format!(
                                    "已为 {app_bg} 绑定核心 {}（已实时作用于 {n} 个运行中进程 / {threads_ok} 线程）",
                                    format_linux_cpulist(&list)
                                ),
                                (Some(list), _, UiLocale::ZhCn) => format!(
                                    "已为 {app_bg} 绑定核心 {}（下次启动生效）",
                                    format_linux_cpulist(&list)
                                ),
                                (None, n, UiLocale::ZhCn) if n > 0 => format!(
                                    "已恢复 {app_bg} 为自动调度（已解除 {n} 个运行中进程的绑核）"
                                ),
                                (None, _, UiLocale::ZhCn) => {
                                    format!("已恢复 {app_bg} 为自动调度全部 CPU 核心")
                                }
                                (Some(list), n, UiLocale::EnUs) if n > 0 => format!(
                                    "Pinned {app_bg} to CPUs {} (applied live to {n} processes / {threads_ok} threads)",
                                    format_linux_cpulist(&list)
                                ),
                                (Some(list), _, UiLocale::EnUs) => format!(
                                    "Pinned {app_bg} to CPUs {} (applies on next launch)",
                                    format_linux_cpulist(&list)
                                ),
                                (None, n, UiLocale::EnUs) if n > 0 => format!(
                                    "Reset {app_bg} to automatic CPU scheduling ({n} live processes restored)"
                                ),
                                (None, _, UiLocale::EnUs) => {
                                    format!("Reset {app_bg} to automatic CPU scheduling")
                                }
                            },
                        };
                        coord_fin.toast(&msg);
                    }
                    Err(err) => {
                        set_badge_state(
                            &badge_fin,
                            BadgeKind::Err,
                            tr(loc, "未生效", "Not Applied"),
                        );
                        let is_cancel = err.contains("cancelled");
                        let msg = if is_cancel {
                            tr(
                                loc,
                                "已取消 Polkit 授权，容器核心绑定未变更。",
                                "Polkit authentication cancelled; CPU binding unchanged.",
                            )
                            .to_string()
                        } else {
                            match loc {
                                UiLocale::ZhCn => format!("保存 CPU 绑核配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving CPU affinity: {err}"),
                            }
                        };
                        coord_fin.toast(&msg);
                    }
                },
            );
        })
    };

    {
        let commit_fn = Rc::clone(&commit_binding);
        reset_btn.connect_clicked(move |_| commit_fn(None));
    }
    {
        let sel_r = Rc::clone(&selected_rc);
        let commit_fn = Rc::clone(&commit_binding);
        let coord_c = coord.clone();
        apply_btn.connect_clicked(move |_| {
            let chosen: Vec<u32> = sel_r.borrow().iter().copied().collect();
            if chosen.is_empty() {
                coord_c.toast(tr(
                    loc,
                    "请至少勾选 1 个 CPU 核心，或点击「恢复自动」。",
                    "Select at least 1 CPU core, or click Reset to Auto.",
                ));
                return;
            }
            commit_fn(Some(chosen));
        });
    }

    popover.set_child(Some(&root));
    popover
}

fn format_perf_hero_desc(gpu_model: Option<&str>, loc: UiLocale) -> String {
    let trimmed = gpu_model.map(str::trim).filter(|s| !s.is_empty());
    match loc {
        UiLocale::ZhCn => {
            let gpu_label = trimmed
                .filter(|name| validate_single_language_copy(UiLocale::ZhCn, name).is_ok())
                .unwrap_or("独立显卡");
            format!(
                "管理四档硬件性能策略、处理器与 {gpu_label} 实时监控图表、应用显卡分配、活跃进程与空闲电源策略。"
            )
        }
        UiLocale::EnUs => {
            let gpu_label = trimmed
                .filter(|name| {
                    !contains_cjk(name) && validate_single_language_copy(UiLocale::EnUs, name).is_ok()
                })
                .unwrap_or("GPU");
            format!(
                "Orchestrate 4-stage performance profiles, live CPU & {gpu_label} telemetry, per-app GPU routing, tasks, and idle timers."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use selandia_design::validate_single_language_copy;

    use super::*;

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
    fn mangohud_preset_and_position_copy_obeys_strict_single_language_rules() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for preset in MangoHudPreset::ALL {
                let (title, tag, desc) = mangohud_preset_copy(preset, loc);
                assert!(
                    validate_single_language_copy(loc, title).is_ok(),
                    "invalid title for {preset:?} ({loc:?}): {title}"
                );
                assert!(
                    validate_single_language_copy(loc, tag).is_ok(),
                    "invalid tag for {preset:?} ({loc:?}): {tag}"
                );
                assert!(
                    validate_single_language_copy(loc, desc).is_ok(),
                    "invalid desc for {preset:?} ({loc:?}): {desc}"
                );
            }
            for pos in MangoHudPosition::ALL {
                let lbl = mangohud_position_label(pos, loc);
                assert!(
                    validate_single_language_copy(loc, lbl).is_ok(),
                    "invalid pos for {pos:?} ({loc:?}): {lbl}"
                );
            }
        }
    }

    #[test]
    fn cpu_topology_and_affinity_badges_obey_strict_single_language_rules() {
        let hybrid_ht = CpuTopologyInfo {
            model_name: "Intel Core".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: vec![8, 9, 10, 11],
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..12).collect(),
            is_hybrid: true,
            has_smt: true,
        };
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let topo_lbl = format_cpu_topology_badge(&hybrid_ht, loc);
            assert!(
                validate_single_language_copy(loc, &topo_lbl).is_ok(),
                "invalid topo badge ({loc:?}): {topo_lbl}"
            );
            for sample in [
                None,
                Some(&[0, 2, 4, 6][..]),
                Some(&[8, 9, 10, 11][..]),
                Some(&[1, 3, 5, 7][..]),
                Some(&[0, 1, 2, 3, 4, 5, 6, 7][..]),
                Some(&[0, 1, 8][..]),
            ] {
                let lbl = format_cpu_binding_button_label(sample, &hybrid_ht, loc);
                assert!(
                    validate_single_language_copy(loc, &lbl).is_ok(),
                    "invalid cpu binding label ({loc:?}): {lbl}"
                );
            }
        }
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

    #[test]
    fn task_manager_controls_and_affinity_presets_obey_i18n_and_topology_rules() {
        let hybrid_ht = CpuTopologyInfo {
            model_name: "Hybrid SMT".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: vec![8, 9, 10, 11],
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..12).collect(),
            is_hybrid: true,
            has_smt: true,
        };
        let homo_smt = CpuTopologyInfo {
            model_name: "Homogeneous SMT".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: Vec::new(),
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..8).collect(),
            is_hybrid: false,
            has_smt: true,
        };
        let plain = CpuTopologyInfo {
            model_name: "Plain".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 1, 2, 3],
            e_core_ids: Vec::new(),
            ht_thread_ids: Vec::new(),
            all_online_ids: vec![0, 1, 2, 3],
            is_hybrid: false,
            has_smt: false,
        };

        assert_eq!(build_process_affinity_presets(&hybrid_ht, UiLocale::ZhCn).len(), 5);
        assert_eq!(build_process_affinity_presets(&homo_smt, UiLocale::ZhCn).len(), 2);
        assert_eq!(build_process_affinity_presets(&plain, UiLocale::ZhCn).len(), 1);
        assert_eq!(format_nice_value(-5), "-5");
        assert_eq!(format_nice_value(0), "0");
        assert_eq!(format_nice_value(10), "+10");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for topo in [&hybrid_ht, &homo_smt, &plain] {
                for (lbl, _) in build_process_affinity_presets(topo, loc) {
                    assert_eq!(
                        validate_single_language_copy(loc, &lbl),
                        Ok(()),
                        "invalid affinity preset ({loc:?}): {lbl}"
                    );
                }
            }
            for (_, lbl) in process_priority_presets(loc) {
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "invalid priority preset ({loc:?}): {lbl}"
                );
            }
            let static_labels = [
                tr(loc, "实时刷新", "Live 2s"),
                tr(loc, "控制", "Manage"),
                tr(loc, "进程详情与内核拓扑", "Process Telemetry"),
                tr(loc, "读取中…", "Loading..."),
                tr(loc, "运行中", "Active"),
                tr(loc, "已暂停", "Paused"),
                tr(loc, "不可用", "Unavailable"),
                tr(loc, "PID", "PID"),
                tr(loc, "父 PID", "Parent PID"),
                tr(loc, "线程数", "Threads"),
                tr(loc, "优先级", "Nice"),
                tr(loc, "进程状态", "State"),
                tr(loc, "物理内存", "Memory"),
                tr(loc, "允许核心", "Allowed CPUs"),
                tr(loc, "cgroup 路径", "cgroup Path"),
                tr(loc, "进程优先级预设", "Process Priority Presets"),
                tr(
                    loc,
                    "降低优先级（+10 / +19）即时生效；提升至 -5 需管理员授权。",
                    "Lowering priority (+10 / +19) applies immediately; -5 requires Polkit.",
                ),
                tr(loc, "即时 CPU 绑核", "Live CPU Core Affinity"),
                tr(loc, "进程状态控制", "Process State Control"),
                tr(loc, "暂停", "Pause (SIGSTOP)"),
                tr(loc, "恢复", "Resume (SIGCONT)"),
                tr(loc, "强制终止", "Force Kill"),
                tr(loc, "授权并应用", "Authorize & Apply"),
                tr(
                    loc,
                    "仅允许向当前登录用户所属进程发送控制与安全退出信号。",
                    "Only processes owned by the active user UID can be controlled or terminated.",
                ),
            ];
            for copy in static_labels {
                assert_eq!(
                    validate_single_language_copy(loc, copy),
                    Ok(()),
                    "invalid task manager copy ({loc:?}): {copy}"
                );
            }
        }
    }
}
