//! Smart occlusion pause & gaming/audio mute policies card (`"wallpapers-smart-policies"`).
//!
//! - **What this file owns**: `build_smart_policies_card` (5 toggle subcards + async
//!   `wallpaper.json` and `performance.json` persistence + IPC reload hooks).
//! - **Explicitly does NOT own**: Multi-display assignment (`assignment_card.rs`) or row widgets.
//! - **Fault-isolation boundary**: `read_only_mode` validates toggles without touching disk or IPC.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::WallpaperdClient;
use niridesk_sys::apps_and_store::MigratedPerformanceState;
use niridesk_sys::db::state_root_dir;

use super::super::{WallpaperDomainShared, build_toggle_subcard};
use super::helpers::sync_policy_status_badge;
use crate::domains::{DomainCoordinator, build_list, build_section_card};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

pub(in crate::domains::wallpapers) fn build_smart_policies_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (pol_card, pol_actions, pol_body) = build_section_card(
        tr(
            loc,
            "智能遮挡暂停与游戏静音策略",
            "Smart Occlusion Pause & Gaming Mute Policies",
        ),
        Some(tr(
            loc,
            "配置手动暂停壁纸、全屏与最大化窗口遮挡自动冻结，以及媒体发声与游戏模式下的智能静音。",
            "Configure manual pause, fullscreen/maximized occlusion freeze, and PipeWire / gaming mode smart audio mute.",
        )),
    );

    let pause_badge = gtk4::Label::new(None);
    sync_policy_status_badge(
        &pause_badge,
        initial.wallpaper_state.manual_paused,
        initial.wallpaper_state.engine.pause_fullscreen,
        initial.wallpaper_state.engine.auto_mute,
        loc,
    );
    pol_actions.append(&pause_badge);

    let policies_list = build_list();

    let (manual_card, manual_sw) = build_toggle_subcard(
        tr(loc, "手动暂停动态壁纸播放", "Pause Live Wallpaper Playback"),
        tr(
            loc,
            "立即冻结视频或动态场景渲染（场景引擎使用进程暂停信号），恢复后继续播放。",
            "Immediately pause video or live scene rendering (uses SIGSTOP/SIGCONT on scene engine) until resumed.",
        ),
        initial.wallpaper_state.manual_paused,
    );
    let (fs_card, fs_sw) = build_toggle_subcard(
        tr(
            loc,
            "全屏或最大化时自动暂停",
            "Auto-Pause on Fullscreen or Maximized",
        ),
        tr(
            loc,
            "窗口遮挡显示器且未打开概览时自动冻结动态壁纸渲染，释放显卡与电源开销。",
            "Automatically freeze video and scene wallpapers when occluded by fullscreen/maximized windows.",
        ),
        initial.wallpaper_state.engine.pause_fullscreen,
    );
    let (mute_card, mute_sw) = build_toggle_subcard(
        tr(
            loc,
            "其他应用播放音频时自动静音",
            "Auto-Mute When Other Apps Play Audio",
        ),
        tr(
            loc,
            "检测到音乐播放器、浏览器或视频通话发声时，自动静音动态壁纸音轨。",
            "Automatically mute wallpaper audio whenever another PipeWire stream is actively playing.",
        ),
        initial.wallpaper_state.engine.auto_mute,
    );
    let (gp_card, gp_sw) = build_toggle_subcard(
        tr(
            loc,
            "游戏模式遮挡自动冻结壁纸",
            "Pause Wallpaper in Gaming Mode",
        ),
        tr(
            loc,
            "切换至游戏性能档且游戏窗口全屏运行时自动冻结壁纸渲染，将显卡算力让给游戏。",
            "Pause dynamic wallpaper rendering when running fullscreen in Gaming performance mode.",
        ),
        initial.user_state.performance.gaming_pause_wallpaper,
    );
    let (gm_card, gm_sw) = build_toggle_subcard(
        tr(
            loc,
            "游戏模式自动静音壁纸音频",
            "Mute Wallpaper Audio in Gaming Mode",
        ),
        tr(
            loc,
            "进入游戏性能档时强制静音所有视频与动态场景壁纸音频，避免背景杂音干扰。",
            "Force wallpaper audio mute while Gaming performance mode is active.",
        ),
        initial.user_state.performance.gaming_mute_wallpaper,
    );

    policies_list.append(&manual_card);
    policies_list.append(&fs_card);
    policies_list.append(&mute_card);
    policies_list.append(&gp_card);
    policies_list.append(&gm_card);
    pol_body.append(&policies_list);

    // Persister for `wallpaper.json` smart pause/mute fields
    let persist_wp_policies: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let p_badge = pause_badge;
        Rc::new(move || {
            let (manual_p, pause_fs, auto_m) = {
                let g = sh.wp_state.borrow();
                (
                    g.manual_paused,
                    g.engine.pause_fullscreen,
                    g.engine.auto_mute,
                )
            };
            sync_policy_status_badge(&p_badge, manual_p, pause_fs, auto_m, loc);
            if rt.read_only_mode {
                return;
            }
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let sock = rt.socket_path.clone();
            rt.tokio_rt.spawn(async move {
                let wd_sock = {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().manual_paused = manual_p;
                    guard.state_mut().engine.pause_fullscreen = pause_fs;
                    guard.state_mut().engine.auto_mute = auto_m;
                    if let Err(err) = guard.save_state() {
                        tracing::warn!(%err, "failed saving smart wallpaper policy state");
                    }
                    guard.wallpaperd_socket_path().to_path_buf()
                };
                let client =
                    WallpaperdClient::new(&wd_sock).with_timeout(Duration::from_millis(500));
                if client.ping().await.is_ok() {
                    let _ = client.set_paused(manual_p, None).await;
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::ReloadPerformancePolicy),
                )
                .await;
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                )
                .await;
            });
        })
    };

    // Persister for `performance.json` (`gaming_pause_wallpaper`, `gaming_mute_wallpaper`)
    let perf_policy_state = Rc::new(RefCell::new((
        initial.user_state.performance.gaming_pause_wallpaper,
        initial.user_state.performance.gaming_mute_wallpaper,
    )));
    let fallback_perf = initial.user_state.performance.clone();
    let persist_gaming_policies: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let p_ref = Rc::clone(&perf_policy_state);
        let fb_perf = fallback_perf;
        let coord_c = coord.clone();
        Rc::new(move || {
            if rt.read_only_mode {
                coord_c.toast(tr(
                    loc,
                    "预览模式：已验证游戏模式壁纸策略。",
                    "Preview mode: gaming wallpaper policy verified.",
                ));
                return;
            }
            let (g_pause, g_mute) = *p_ref.borrow();
            let lock = Arc::clone(&rt.perf_write_lock);
            let orch = Arc::clone(&rt.perf_orchestrator);
            let sock = rt.socket_path.clone();
            let fb = fb_perf.clone();
            rt.tokio_rt.spawn(async move {
                {
                    let _guard = lock.lock().await;
                    let perf_path = state_root_dir().join("performance.json");
                    let mut cfg: MigratedPerformanceState =
                        niridesk_sys::fs_safe::read_string_bounded_strict(
                            &perf_path,
                            256 * 1024,
                            true,
                        )
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or(fb);
                    cfg.gaming_pause_wallpaper = g_pause;
                    cfg.gaming_mute_wallpaper = g_mute;
                    if let Err(err) = write_json_atomic(&perf_path, &cfg) {
                        tracing::warn!(%err, "failed saving gaming wallpaper policies");
                    }
                }
                {
                    let mut og = orch.lock().await;
                    og.policy.gaming_pause_wallpaper = g_pause;
                    og.policy.gaming_mute_wallpaper = g_mute;
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::ReloadPerformancePolicy),
                )
                .await;
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                )
                .await;
            });
        })
    };

    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_wp_policies);
        manual_sw.connect_state_set(move |_, active| {
            st_ref.borrow_mut().manual_paused = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_wp_policies);
        fs_sw.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.pause_fullscreen = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_wp_policies);
        mute_sw.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.auto_mute = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let p_ref = Rc::clone(&perf_policy_state);
        let save = Rc::clone(&persist_gaming_policies);
        gp_sw.connect_state_set(move |_, active| {
            p_ref.borrow_mut().0 = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let p_ref = Rc::clone(&perf_policy_state);
        let save = Rc::clone(&persist_gaming_policies);
        gm_sw.connect_state_set(move |_, active| {
            p_ref.borrow_mut().1 = active;
            save();
            glib::Propagation::Proceed
        });
    }

    pol_card
}
