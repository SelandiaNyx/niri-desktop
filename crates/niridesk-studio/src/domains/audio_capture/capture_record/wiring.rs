//! Signal wiring and off-thread task orchestration for Domain 4 card `"capture-center"`.
//!
//! - **What this file owns**: [`wire_capture_record_widgets`] covering saved-config load,
//!   availability + daemon recording-state probing, screenshot actions, off-thread folder launch
//!   (`resolve_existing_folder_target`), and hardware recording toggle.
//! - **Does NOT own**: Widget construction (`ui_layout.rs`).
//! - **Lifecycle safety**: Runs `path.exists()` off the GTK main thread via `spawn_blocking`, and
//!   downgrades widget handles inside async completion callbacks to avoid strong self-capture cycles.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, UiLocale};
use niridesk_sys::{
    CaptureError, RecordCodec, RecordTarget, ScreenRecorderConfig, ScreenRecorderController,
    ScreenshotTarget, capture_region_screenshot, default_recordings_dir,
    is_niridesk_capture_available, trigger_niri_screenshot,
};

use super::ui_layout::CaptureRecordWidgets;
use super::{format_capture_engine_badge, resolve_existing_folder_target};
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

pub(super) fn format_open_folder_error_toast(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "无法启动文件管理器打开输出目录。",
        "Could not launch file manager for the output folder.",
    )
}

pub(super) fn wire_capture_record_widgets(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    native_capture_available: bool,
    loc: UiLocale,
) {
    // Load saved recorder config off-thread
    {
        let rt_load = runtime.clone();
        let cfg_load = Rc::clone(&w.rec_cfg);
        let target_dd_w = w.rec_target_dd.downgrade();
        let codec_dd_w = w.rec_codec_dd.downgrade();
        let desk_sw_w = w.rec_desk_sw.downgrade();
        let mic_sw_w = w.rec_mic_sw.downgrade();
        let fps_seg_load = w.fps_seg.clone();
        coord.spawn_scoped(
            &rt_load,
            async move {
                tokio::task::spawn_blocking(ScreenRecorderConfig::load_default)
                    .await
                    .ok()
            },
            move |loaded_opt| {
                let Some(loaded) = loaded_opt else {
                    return;
                };
                if let Some(dd) = target_dd_w.upgrade() {
                    dd.set_selected(match loaded.target {
                        RecordTarget::FocusedWindow => 1,
                        RecordTarget::Portal => 2,
                        RecordTarget::Screen | RecordTarget::Output(_) => 0,
                    });
                }
                if let Some(dd) = codec_dd_w.upgrade() {
                    dd.set_selected(match loaded.codec {
                        RecordCodec::Av1 => 1,
                        RecordCodec::Hevc => 2,
                        RecordCodec::H264 => 3,
                        RecordCodec::Auto => 0,
                    });
                }
                if let Some(sw) = desk_sw_w.upgrade() {
                    sw.set_active(loaded.include_desktop_audio);
                }
                if let Some(sw) = mic_sw_w.upgrade() {
                    sw.set_active(loaded.include_microphone);
                }
                fps_seg_load.set_active(loaded.fps);
                *cfg_load.borrow_mut() = loaded;
            },
        );
    }

    // Probe PATH availability and authoritative shell `recording_active` state off-thread.
    {
        let rec_arc = Arc::clone(&runtime.screen_recorder);
        let sock_init = runtime.socket_path.clone();
        let ro_init = runtime.read_only_mode;
        let btn_w = w.rec_toggle_btn.downgrade();
        let inst_w = w.rec_install_btn.downgrade();
        let badge_w = w.rec_badge.downgrade();
        let cap_badge_w = w.cap_engine_badge.downgrade();
        let opts_w = w.rec_opts.downgrade();
        coord.spawn_scoped(
            runtime,
            async move {
                let (rec_ok, cap_ok) = tokio::task::spawn_blocking(move || {
                    let rec_ok = ScreenRecorderController::is_installed();
                    let cap_ok = native_capture_available || is_niridesk_capture_available();
                    (rec_ok, cap_ok)
                })
                .await
                .unwrap_or((false, native_capture_available));
                let active = if rec_ok {
                    // Prefer `niridesk-shell`'s authoritative `recording_active` state so recordings
                    // started via hotkey or Rail pill show accurately inside Studio immediately.
                    let daemon_active = match tokio::time::timeout(
                        std::time::Duration::from_millis(450),
                        niridesk_ipc::IpcClient::send_oneshot(
                            &sock_init,
                            DaemonRequest::GetStateSnapshot,
                        ),
                    )
                    .await
                    {
                        Ok(Ok(niridesk_ipc::DaemonResponse::StateSnapshot(snap))) => {
                            Some(snap.recording_active)
                        }
                        _ => None,
                    };
                    match daemon_active {
                        Some(active) => active,
                        None => rec_arc.lock().await.status().active,
                    }
                } else {
                    false
                };
                (rec_ok, cap_ok, active)
            },
            move |(rec_ok, cap_ok, active)| {
                let (ek, et, etip) = format_capture_engine_badge(cap_ok, loc);
                if let Some(cap_badge) = cap_badge_w.upgrade() {
                    set_badge_state(&cap_badge, ek, et);
                    cap_badge.set_tooltip_text(Some(etip));
                }
                if !rec_ok {
                    if let Some(inst) = inst_w.upgrade() {
                        inst.set_visible(true);
                    }
                    if let Some(btn) = btn_w.upgrade() {
                        btn.set_sensitive(false);
                        btn.set_tooltip_text(Some(tr(
                            loc,
                            "缺少 niridesk-capture 或 ffmpeg，无法启动硬件录屏",
                            "niridesk-capture or ffmpeg is missing; cannot start recording",
                        )));
                    }
                    if let Some(badge) = badge_w.upgrade() {
                        set_badge_state(
                            &badge,
                            BadgeKind::Warn,
                            tr(loc, "缺少依赖", "Missing dependency"),
                        );
                        badge.set_tooltip_text(Some(tr(
                            loc,
                            "请确保 niridesk-capture 与 ffmpeg 可用",
                            "Ensure both niridesk-capture and ffmpeg are available",
                        )));
                    }
                    return;
                }
                if let Some(inst) = inst_w.upgrade() {
                    inst.set_visible(false);
                }
                if let Some(btn) = btn_w.upgrade() {
                    btn.set_sensitive(!ro_init);
                    if active {
                        btn.remove_css_class("nd-action-primary");
                        btn.add_css_class("nd-action-danger");
                        btn.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                    }
                }
                if let Some(badge) = badge_w.upgrade() {
                    if active {
                        set_badge_state(
                            &badge,
                            BadgeKind::Err,
                            tr(loc, "● 录制中", "● REC"),
                        );
                    } else {
                        set_badge_state(
                            &badge,
                            BadgeKind::Ok,
                            tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready"),
                        );
                        badge.set_tooltip_text(None);
                    }
                }
                if active
                    && let Some(opts) = opts_w.upgrade()
                {
                    opts.set_sensitive(false);
                }
            },
        );
    }

    let last_capture_dir: Rc<RefCell<PathBuf>> = Rc::new(RefCell::new(default_recordings_dir()));

    // Open output folder (filesystem existence checks offloaded off GTK main thread)
    {
        let rt_open = runtime.clone();
        let dir_ref = Rc::clone(&last_capture_dir);
        let coord_open = coord.clone();
        w.open_cap_dir_btn.connect_clicked(move |_| {
            let candidate = dir_ref.borrow().clone();
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let coord_done = coord_open.clone();
            coord_open.spawn_scoped(
                &rt_open,
                async move {
                    tokio::task::spawn_blocking(move || {
                        resolve_existing_folder_target(&candidate, home.as_deref())
                    })
                    .await
                    .unwrap_or_else(|_| PathBuf::from("/"))
                },
                move |target| {
                    let uri = gtk4::gio::File::for_path(&target).uri();
                    let coord_launch = coord_done.clone();
                    let toast_w = coord_done.toast_overlay.downgrade();
                    let expected_gen = coord_done.generation();
                    gtk4::gio::AppInfo::launch_default_for_uri_async(
                        &uri,
                        gtk4::gio::AppLaunchContext::NONE,
                        gtk4::gio::Cancellable::NONE,
                        move |res| {
                            if let Err(err) = res {
                                tracing::warn!(%err, "launch_default_for_uri_async failed for capture dir");
                                if coord_launch.generation() == expected_gen
                                    && toast_w.upgrade().is_some_and(|t| t.is_mapped())
                                {
                                    coord_launch.toast(format_open_folder_error_toast(loc));
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Wire Region Screenshot
    {
        let rt = runtime.clone();
        let annotate_sw_w = w.annotate_switch.downgrade();
        let st_lbl_w = w.cap_status_lbl.downgrade();
        let dir_ref = Rc::clone(&last_capture_dir);
        let coord_c = coord.clone();
        w.btn_shot_region.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let open_annotation = annotate_sw_w
                .upgrade()
                .is_some_and(|sw| sw.is_active());
            let st_done_w = st_lbl_w.clone();
            let dir_done = Rc::clone(&dir_ref);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { capture_region_screenshot(None, open_annotation).await },
                move |res| match res {
                    Ok(out) => {
                        if let Some(parent) = out.saved_path.parent() {
                            *dir_done.borrow_mut() = parent.to_path_buf();
                        }
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.set_text(&out.saved_path.display().to_string());
                        }
                    }
                    Err(CaptureError::Cancelled) => {
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.set_text(tr(loc, "区域截图已取消。", "Region capture cancelled."));
                        }
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => {
                                "区域截图未完成，请确认 niridesk-capture 与 Wayland 合成器运行正常。"
                                    .to_string()
                            }
                            UiLocale::EnUs => format!("Region capture failed: {err}"),
                        };
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }

    // Wire Window & Screen Screenshots
    for (btn, target) in [
        (&w.btn_shot_win, ScreenshotTarget::FocusedWindow),
        (&w.btn_shot_screen, ScreenshotTarget::FocusedScreen),
    ] {
        let rt = runtime.clone();
        let st_lbl_w = w.cap_status_lbl.downgrade();
        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                return;
            };
            let st_done_w = st_lbl_w.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { trigger_niri_screenshot(&client, target, false, None).await },
                move |res| match res {
                    Ok(_) => {
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.set_text(tr(loc, "已执行合成器原生截图。", "Screenshot captured."));
                        }
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("合成器截图失败：{err}"),
                            UiLocale::EnUs => format!("Compositor screenshot failed: {err}"),
                        };
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }

    // Recorder options
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_target_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().target = match dd.selected() {
                1 => RecordTarget::FocusedWindow,
                2 => RecordTarget::Portal,
                _ => RecordTarget::Screen,
            };
        });
    }
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_codec_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().codec = match dd.selected() {
                1 => RecordCodec::Av1,
                2 => RecordCodec::Hevc,
                3 => RecordCodec::H264,
                _ => RecordCodec::Auto,
            };
        });
    }
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_desk_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().include_desktop_audio = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_mic_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().include_microphone = a;
            glib::Propagation::Proceed
        });
    }

    // Toggle hardware recording (weak handles prevent strong self-capture cycles)
    {
        let rt = runtime.clone();
        let cfg = Rc::clone(&w.rec_cfg);
        let badge_w = w.rec_badge.downgrade();
        let opts_w = w.rec_opts.downgrade();
        let st_lbl_w = w.cap_status_lbl.downgrade();
        let coord_c = coord.clone();
        let dir_rec = last_capture_dir;

        w.rec_toggle_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let rec_arc = Arc::clone(&rt.screen_recorder);
            let snap_cfg = cfg.borrow().clone();
            let btn_done_w = btn.downgrade();
            let badge_done_w = badge_w.clone();
            let opts_done_w = opts_w.clone();
            let st_done_w = st_lbl_w.clone();
            let coord_done = coord_c.clone();
            let dir_done = Rc::clone(&dir_rec);
            let rt_ipc = rt.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    // Always persist the selected recording config (`screen-recorder.json`) first
                    // so `niridesk-shell` (single authoritative recorder owner) and `Mod+Shift+R`
                    // use the exact FPS/codec/target/audio settings chosen in Studio.
                    let save_cfg = snap_cfg.clone();
                    if let Err(err) = tokio::task::spawn_blocking(move || save_cfg.save_default())
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                    {
                        tracing::warn!(%err, "failed saving screen-recorder.json");
                    }

                    // Prefer delegating to `niridesk-shell` when online so Studio, `Mod+Shift+R`,
                    // and the Rail `● REC` pill share ONE `niridesk-capture record` process (zero
                    // duplicate encoder contention or split-brain toggle inversion).
                    let daemon_res = tokio::time::timeout(
                        std::time::Duration::from_millis(800),
                        niridesk_ipc::IpcClient::send_oneshot(
                            &rt_ipc.socket_path,
                            DaemonRequest::ScreenRecordToggle,
                        ),
                    )
                    .await;
                    if let Ok(Ok(niridesk_ipc::DaemonResponse::Ack { .. })) = daemon_res {
                        // Brief settle so `ScreenRecorderState::toggle` updates `recording_active`.
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let now_active = match tokio::time::timeout(
                            std::time::Duration::from_millis(500),
                            niridesk_ipc::IpcClient::send_oneshot(
                                &rt_ipc.socket_path,
                                DaemonRequest::GetStateSnapshot,
                            ),
                        )
                        .await
                        {
                            Ok(Ok(niridesk_ipc::DaemonResponse::StateSnapshot(snap))) => {
                                snap.recording_active
                            }
                            Ok(Ok(other)) => {
                                return Err(format!(
                                    "{}: {other:?}",
                                    tr(loc, "未收到录屏状态确认", "unexpected daemon reply")
                                ));
                            }
                            Ok(Err(err)) => return Err(err.to_string()),
                            Err(_) => {
                                return Err(tr(
                                    loc,
                                    "无法确认桌面守护录屏状态（超时）",
                                    "Timed out verifying shell recorder state",
                                )
                                .to_string());
                            }
                        };
                        if now_active {
                            return Ok(Ok(niridesk_sys::ScreenRecorderStatus {
                                installed: true,
                                active: true,
                                pid: None,
                                elapsed_ms: 0,
                                fps: snap_cfg.fps.as_u32(),
                                output_path: Some(snap_cfg.output_dir.clone()),
                            }));
                        }
                        return Ok(Err(None));
                    }

                    // Fallback to local Studio-owned recorder ONLY when `niridesk-shell` is offline.
                    let mut guard = rec_arc.lock().await;
                    if guard.status().active {
                        guard.stop().await.map(Err).map_err(|e| e.to_string())
                    } else {
                        guard.start(&snap_cfg).map(Ok).map_err(|e| e.to_string())
                    }
                },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(Ok(_)) => {
                                btn_done.remove_css_class("nd-action-primary");
                                btn_done.add_css_class("nd-action-danger");
                                btn_done.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                            }
                            Ok(Err(_)) | Err(_) => {
                                btn_done.remove_css_class("nd-action-danger");
                                btn_done.add_css_class("nd-action-primary");
                                btn_done.set_label(tr(loc, "开始硬件录屏", "Start Recording"));
                            }
                        }
                    }
                    match res {
                        Ok(Ok(status)) => {
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Err,
                                    tr(loc, "● 录制中", "● REC"),
                                );
                            }
                            if let Some(opts_done) = opts_done_w.upgrade() {
                                opts_done.set_sensitive(false);
                            }
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.set_text(&match loc {
                                    UiLocale::ZhCn => format!("硬件录屏已开始 · {} FPS", status.fps),
                                    UiLocale::EnUs => format!("Recording started · {} FPS", status.fps),
                                });
                                st_done.set_tooltip_text(None);
                            }
                        }
                        Ok(Err(Some(done))) => {
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Ok,
                                    tr(loc, "录屏已保存", "Recording Saved"),
                                );
                            }
                            if let Some(opts_done) = opts_done_w.upgrade() {
                                opts_done.set_sensitive(true);
                            }
                            if let Some(parent) = done.output_path.parent() {
                                *dir_done.borrow_mut() = parent.to_path_buf();
                            }
                            let full_path = done.output_path.display().to_string();
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.set_text(&full_path);
                                st_done.set_tooltip_text(Some(&full_path));
                            }
                            coord_done.toast(tr(loc, "录屏文件已保存。", "Screen recording saved."));
                        }
                        Ok(Err(None)) => {
                            if let Some(opts_done) = opts_done_w.upgrade() {
                                opts_done.set_sensitive(true);
                            }
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Ok,
                                    tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready"),
                                );
                            }
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.set_text(tr(
                                    loc,
                                    "录屏已停止并由桌面守护进程保存。",
                                    "Screen recording stopped and saved by shell daemon.",
                                ));
                            }
                        }
                        Err(err) => {
                            if let Some(opts_done) = opts_done_w.upgrade() {
                                opts_done.set_sensitive(true);
                            }
                            let msg = match loc {
                                UiLocale::ZhCn => format!("录屏操作失败：{err}"),
                                UiLocale::EnUs => format!("Screen recorder failed: {err}"),
                            };
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.set_text(&msg);
                                st_done.set_tooltip_text(Some(&msg));
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }
}
