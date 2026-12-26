//! Four-stage `PerfMode` profile selector and Auto-Gaming boost toggle for Domain 6.
//!
//! - **What this file owns**:
//!   Builds the `"perf-modes"` card inside the `"sched"` sub-tab: `sched_ext` / `GameMode`
//!   availability badge, Auto-Gaming `Switch`, 4-tile `PerfMode` selector grid, optimistic UI
//!   updates synchronized with the domain hero badge, and serialized read-modify-write persistence
//!   to `performance.json` followed by IPC (`PerfSet` / `PerfSetAuto`) with local orchestrator
//!   fallback.
//! - **Explicitly does NOT touch**: Does not own `sched_ext` / CPU governor controls (`silicon_scx`),
//!   live telemetry sparklines (`cockpit_card`), or idle timers (`power_timers_card`).
//! - **Fault-isolation & safety boundaries**: Uses `runtime.perf_write_lock` with disk
//!   read-modify-write so Domain 2 wallpaper gaming flags in `performance.json` are never clobbered;
//!   rolls back UI & cached state on atomic write failure and stays inert in `read_only_mode`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, PerfMode, UiLocale};
use niridesk_sys::state_root_dir;

use crate::domains::sanitize::sanitize_error_text;
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_section_card, build_tile_grid,
    configure_ellipsize, set_pointer,
};
use crate::i18n_helpers::perf_mode_copy;
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

use super::format_perf_hero_badge;

const MAX_PERF_ERR_CHARS: usize = 200;

/// Format a sanitized single-line error toast for performance profile persistence failures.
pub(super) fn format_perf_apply_err(raw_err: &str, loc: UiLocale) -> String {
    let safe = sanitize_error_text(raw_err, MAX_PERF_ERR_CHARS);
    let prefix = tr(
        loc,
        "应用性能模式失败（已回滚）",
        "Failed applying performance profile (reverted)",
    );
    if safe.is_empty() {
        prefix.to_string()
    } else {
        match loc {
            UiLocale::ZhCn => format!("{prefix}：{safe}"),
            UiLocale::EnUs => format!("{prefix}: {safe}"),
        }
    }
}

pub(super) fn build_perf_modes_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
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
    sched_badge.add_css_class("nd-badge");

    let auto_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let auto_lbl = gtk4::Label::new(Some(tr(loc, "游戏全屏自动提频", "Auto-Gaming Boost")));
    auto_lbl.add_css_class("nd-caption");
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

    let mode_grid = build_tile_grid(4);

    type ModeButtonRef = (PerfMode, glib::WeakRef<gtk4::Button>);
    let mode_buttons: Rc<RefCell<Vec<ModeButtonRef>>> = Rc::new(RefCell::new(Vec::new()));

    for mode in PerfMode::ALL {
        let (title, desc, css_slug) = perf_mode_copy(mode, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-tile");
        btn.add_css_class(css_slug);
        if mode == init_mode {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        top.set_valign(gtk4::Align::Center);
        let t_lbl = gtk4::Label::new(Some(title));
        t_lbl.add_css_class("nd-row-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);
        configure_ellipsize(&t_lbl, 16);

        let q_tag = gtk4::Label::new(Some(&match loc {
            UiLocale::ZhCn => format!("{} 帧", mode.pipewire_quantum()),
            UiLocale::EnUs => format!("{}f", mode.pipewire_quantum()),
        }));
        q_tag.add_css_class("nd-badge");
        q_tag.add_css_class("nd-tabular");
        q_tag.set_valign(gtk4::Align::Center);
        top.append(&t_lbl);
        top.append(&q_tag);

        btn.set_child(Some(&top));

        let full_tip = match loc {
            UiLocale::ZhCn => format!(
                "{title} · {} 帧缓冲\n{desc}",
                mode.pipewire_quantum()
            ),
            UiLocale::EnUs => format!(
                "{title} · {} frames quantum\n{desc}",
                mode.pipewire_quantum()
            ),
        };
        if runtime.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(&match loc {
                UiLocale::ZhCn => format!("只读预览模式\n{full_tip}"),
                UiLocale::EnUs => format!("Read-only preview\n{full_tip}"),
            }));
        } else {
            btn.set_tooltip_text(Some(&full_tip));
        }
        append_tile_to_grid(&mode_grid, &btn, 160);
        mode_buttons.borrow_mut().push((mode, btn.downgrade()));
    }
    if runtime.read_only_mode {
        auto_switch.set_sensitive(false);
        auto_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    let perf_state = Rc::new(RefCell::new(initial.user_state.performance.clone()));
    let active_mode_state = Rc::new(std::cell::Cell::new(init_mode));
    let active_auto_state = Rc::new(std::cell::Cell::new(initial.shell_snapshot.perf_auto));
    // Weak widget refs break `btn -> sync_ui/persist_perf -> mode_buttons -> btn` and
    // `auto_switch -> sync_ui/persist_perf -> auto_switch` strong GTK reference cycles.
    let sync_mode_ui: Rc<dyn Fn(PerfMode, bool)> = {
        let all_m = Rc::clone(&mode_buttons);
        let h_badge = hero_badge.downgrade();
        let auto_sw = auto_switch.downgrade();
        let mode_st = Rc::clone(&active_mode_state);
        let auto_st = Rc::clone(&active_auto_state);
        Rc::new(move |mode, auto_on| {
            mode_st.set(mode);
            auto_st.set(auto_on);
            for (m, b_weak) in all_m.borrow().iter() {
                if let Some(b) = b_weak.upgrade() {
                    if *m == mode {
                        b.add_css_class("selected");
                    } else {
                        b.remove_css_class("selected");
                    }
                }
            }
            if let Some(sw) = auto_sw.upgrade()
                && sw.is_active() != auto_on
            {
                sw.set_active(auto_on);
                sw.set_state(auto_on);
            }
            let (m_title, _, _) = perf_mode_copy(mode, loc);
            if let Some(hb) = h_badge.upgrade() {
                hb.set_text(&format_perf_hero_badge(m_title, auto_on, loc));
            }
        })
    };

    type PersistPerfFn = Rc<dyn Fn(Option<PerfMode>, Option<bool>, PerfMode, bool)>;
    let persist_perf: PersistPerfFn = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let perf_ref = Rc::clone(&perf_state);
        let rollback_ui = Rc::clone(&sync_mode_ui);
        Rc::new(move |mode_opt, auto_opt, prev_mode, prev_auto| {
            if rt.read_only_mode {
                return;
            }
            let prev_work_mode = {
                let mut g = perf_ref.borrow_mut();
                let saved_work_mode = g.work_mode.clone();
                if let Some(m) = mode_opt {
                    g.mode = m.as_slug().to_string();
                    if m != PerfMode::Gaming {
                        g.work_mode = m.as_slug().to_string();
                    }
                }
                if let Some(a) = auto_opt {
                    g.auto_dynamic = a;
                }
                saved_work_mode
            };
            let lock = Arc::clone(&rt.perf_write_lock);
            let sock = rt.socket_path.clone();
            let orch = Arc::clone(&rt.perf_orchestrator);
            let perf_revert = Rc::clone(&perf_ref);
            let rb_ui = Rc::clone(&rollback_ui);
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _guard = lock.lock().await;
                    let disk_err = tokio::task::spawn_blocking(move || {
                        // Read-modify-write from disk so Domain 2 wallpaper gaming flags are never clobbered.
                        let perf_path = state_root_dir().join("performance.json");
                        let mut disk_cfg = niridesk_sys::load_user_desktop_state().performance;
                        if let Some(m) = mode_opt {
                            disk_cfg.mode = m.as_slug().to_string();
                            if m != PerfMode::Gaming {
                                disk_cfg.work_mode = m.as_slug().to_string();
                            }
                        }
                        if let Some(a) = auto_opt {
                            disk_cfg.auto_dynamic = a;
                        }
                        write_json_atomic(&perf_path, &disk_cfg)
                            .err()
                            .map(|e| e.to_string())
                    })
                    .await
                    .unwrap_or_else(|e| Some(e.to_string()));

                    let daemon_fallback = if let Some(target_mode) = mode_opt {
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
                            let _outcome = og.apply_mode(target_mode, false).await;
                            true
                        } else {
                            false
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
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    (disk_err, daemon_fallback)
                },
                move |(disk_err, daemon_fallback)| {
                    if let Some(err) = disk_err {
                        {
                            let mut g = perf_revert.borrow_mut();
                            g.mode = prev_mode.as_slug().to_string();
                            g.work_mode = prev_work_mode;
                            g.auto_dynamic = prev_auto;
                        }
                        rb_ui(prev_mode, prev_auto);
                        coord_done.toast(&format_perf_apply_err(&err, loc));
                    } else if daemon_fallback {
                        coord_done.toast(tr(
                            loc,
                            "已保存配置，但守护进程未响应（已尝试本地回退应用）。",
                            "Saved locally, but daemon did not respond (applied local fallback).",
                        ));
                    }
                },
            );
        })
    };

    for (mode, btn_weak) in mode_buttons.borrow().iter() {
        let Some(btn) = btn_weak.upgrade() else {
            continue;
        };
        let target_mode = *mode;
        let rt = runtime.clone();
        let sync_ui = Rc::clone(&sync_mode_ui);
        let mode_st = Rc::clone(&active_mode_state);
        let auto_st = Rc::clone(&active_auto_state);
        let save_perf = Rc::clone(&persist_perf);

        btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let prev_mode = mode_st.get();
            let prev_auto = auto_st.get();
            if prev_mode == target_mode {
                return;
            }
            sync_ui(target_mode, prev_auto);
            save_perf(Some(target_mode), None, prev_mode, prev_auto);
        });
    }

    {
        let rt = runtime.clone();
        let sync_ui = Rc::clone(&sync_mode_ui);
        let mode_st = Rc::clone(&active_mode_state);
        let auto_st = Rc::clone(&active_auto_state);
        let save_perf = Rc::clone(&persist_perf);
        auto_switch.connect_state_set(move |_, active| {
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            let prev_mode = mode_st.get();
            let prev_auto = auto_st.get();
            if prev_auto == active {
                return glib::Propagation::Proceed;
            }
            sync_ui(prev_mode, active);
            save_perf(None, Some(active), prev_mode, prev_auto);
            glib::Propagation::Proceed
        });
    }

    perf_body.append(&mode_grid);
    perf_card
}
