//! Domain 6 — Performance, Gaming & Processes (`StudioTab::PerformanceGaming`):
//! - 4-Stage `PerfMode` + Auto-Gaming + `scx-scheds` / `GameMode` status
//! - CPU + Intel Arc B580 (`xe`) Cairo Smooth Sparklines + DDR5 RAM & ZRAM Swap meters
//! - Per-Application GPU Routing (`gpu_app_prefs.json` `Auto` / `dGPU` / `iGPU`)
//! - Live `/proc` Process & GPU Task Manager (`ProcessSampler` + UID-guarded `terminate_user_process`)
//! - Idle / Lock / Screen-Off / Suspend Power Timers (`power.json`)

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::{Rgb, tr};
use selandia_ipc::{DaemonRequest, IpcClient, PerfMode, StudioTab, UiLocale};
use selandia_sys::{
    DesktopAppEntry, GpuLaunchMode, MangoHudPosition, MangoHudPreset, ProcessEntry,
    SystemTelemetrySnapshot, apply_mangohud_preset, set_gpu_app_routing_pref, state_root_dir,
    terminate_user_process,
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

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "硬件调度、游戏与进程", "PERFORMANCE, GAMING & TASKS"),
        tr(loc, "性能与游戏", "Performance & Gaming"),
        tr(
            loc,
            "管理四档硬件性能策略、处理器与 Intel Arc B580 实时监控图表、应用独显分配、活跃进程与空闲电源策略。",
            "Orchestrate 4-stage performance profiles, live CPU & Intel Arc B580 telemetry, per-app GPU routing, tasks, and idle timers.",
        ),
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
    // Card 3: Per-Application GPU Routing (`gpu_app_prefs.json` 独显/核显分配)
    // ========================================================================
    let (route_card, route_actions, route_body) = build_section_card(
        tr(loc, "应用级显卡渲染分配", "Per-Application GPU Routing"),
        Some(tr(
            loc,
            "为桌面应用程序指定启动时使用独立显卡 (dGPU) 或集成显卡 (iGPU)。",
            "Assign discrete (dGPU) or integrated graphics (iGPU) launch preferences per desktop application.",
        )),
    );
    coord.register_card("perf-gpu-routing", &scroller, &route_card);

    let gpu_prefs_rc: Rc<RefCell<HashMap<String, GpuLaunchMode>>> =
        Rc::new(RefCell::new(initial.gpu_app_prefs.clone()));
    let route_badge = gtk4::Label::new(Some("gpu_app_prefs.json"));
    route_badge.add_css_class("nyx-badge");
    route_actions.append(&route_badge);

    let route_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索桌面应用程序名称以设置独显或核显…",
            "Filter desktop applications to assign dGPU or iGPU...",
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
        .min_content_height(220)
        .max_content_height(380)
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
        let prefs_ref = Rc::clone(&gpu_prefs_rc);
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
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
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
                configure_ellipsize(&lbl, 36);

                let id_lbl = gtk4::Label::new(Some(&desktop_id));
                id_lbl.add_css_class("nyx-caption");
                id_lbl.add_css_class("nyx-user-content");
                id_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&id_lbl, 40);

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
            "完整浏览并搜索当前用户与系统进程（含对应应用图标、CPU、内存与 DRM 显卡占用），支持安全结束用户进程。",
            "Browse and filter all user or system processes with app icons, CPU, RAM, and DRM GPU usage, and safely terminate user tasks.",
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
    let btn_proc_refresh = gtk4::Button::with_label(tr(loc, "刷新进程", "Refresh"));
    btn_proc_refresh.add_css_class("nyx-pill-btn");
    set_pointer(&btn_proc_refresh);

    proc_actions.append(&btn_sort_cpu);
    proc_actions.append(&btn_sort_ram);
    proc_actions.append(&btn_sort_name);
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
        "仅允许向当前登录用户所属进程发送安全退出信号。",
        "Only processes owned by the active user UID can be terminated.",
    )));
    proc_status_lbl.add_css_class("nyx-caption");
    proc_status_lbl.set_halign(gtk4::Align::Start);

    proc_body.append(&proc_scroller);
    proc_body.append(&proc_status_lbl);
    page.append(&proc_card);

    let refresh_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));

    let render_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let procs_ref = Rc::clone(&all_procs_rc);
        let idx_ref = Rc::clone(&app_index_rc);
        let sort_c = Rc::clone(&proc_sort);
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let search_w = proc_search.clone();
        let list_w = proc_list_box;
        let count_w = proc_count_lbl;
        let expand_w = btn_proc_expand.clone();
        let st_lbl = proc_status_lbl;
        let slot_r = Rc::clone(&refresh_procs_slot);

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
                &opts,
                &rt,
                &st_lbl,
                &coord_c,
                &slot_r,
                loc,
            );
        })
    };

    render_procs();

    let refresh_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let procs_ref = Rc::clone(&all_procs_rc);
        let render_fn = Rc::clone(&render_procs);

        Rc::new(move || {
            let sampler = Arc::clone(&rt.process_sampler);
            let procs_done = Rc::clone(&procs_ref);
            let render_done = Rc::clone(&render_fn);
            rt.spawn_on_main(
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
                    *procs_done.borrow_mut() = procs;
                    render_done();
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
    opts: &ProcessViewOptions<'_>,
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    refresh_slot: &ProcRefreshSlot,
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

        let can_kill =
            !rt.read_only_mode && proc.owned_by_current_user && proc.pid > 1 && proc.pid != self_pid;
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
}
