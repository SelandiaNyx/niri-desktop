//! Card `"audio-privacy-shield"` — Live microphone/camera occupancy audit, global mic mute,
//! and persistent hardware-level `uvcvideo` camera privacy kill-switch.
//!
//! - **What this file owns**:
//!   - 2-column camera & microphone posture tile grid.
//!   - One-click default microphone mute toggle button (`AudioController::set_source_mute`).
//!   - Persistent `uvcvideo` camera block switch (`/etc/modprobe.d/98-niridesk-camera-block.conf`).
//!   - Active camera/mic process holder list with `.nd-user-content` names.
//! - **Explicitly does NOT own**: Mixer volumes/profiles (`devices_profiles.rs`) or screencast
//!   privacy layer rules (`screencast_control.rs`).
//! - **Safety invariants**: Blocking `uvcvideo` prompts `confirm_destructive` and reverts the
//!   switch cleanly on cancel/error; never blocks the GTK main thread.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    MediaPrivacyKind, MediaPrivacySnapshot, probe_media_privacy_snapshot,
    set_camera_privacy_shield_via_polkit,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_empty_state, build_list,
    build_list_row, build_section_card, build_tile_grid, clear_box_children, confirm_destructive,
    make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

fn make_stat_tile(title: &str, value: &str) -> (gtk4::Box, gtk4::Label) {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tile.add_css_class("nd-tile");
    let t = gtk4::Label::new(Some(title));
    t.add_css_class("nd-caption");
    t.set_xalign(0.0);
    t.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let v = gtk4::Label::new(Some(value));
    v.add_css_class("nd-row-title");
    v.set_xalign(0.0);
    v.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    tile.append(&t);
    tile.append(&v);
    (tile, v)
}

/// Build Domain 4 card `"audio-privacy-shield"`.
pub(in crate::domains::audio_capture) fn build_media_privacy_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "麦克风与摄像头隐私护盾", "Mic & Camera Privacy Shield"),
        Some(tr(
            loc,
            "实时审阅占用摄像头与麦克风的进程，提供一键静音与 uvcvideo 驱动级屏蔽。",
            "Audit active camera and microphone holders, toggle global mic mute, and block uvcvideo via Polkit.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    let mic_mute_btn = make_pill_button(tr(loc, "静音麦克风", "Mute Mic"), false);
    mic_mute_btn.set_sensitive(!runtime.read_only_mode);
    actions.append(&refresh_btn);
    actions.append(&mic_mute_btn);

    let grid = build_tile_grid(2);
    let (cam_tile, cam_val) = make_stat_tile(
        tr(loc, "V4L2 摄像头状态", "V4L2 Cameras"),
        tr(loc, "检测中…", "Probing…"),
    );
    let (mic_tile, mic_val) = make_stat_tile(
        tr(loc, "ALSA 录音通道", "Mic Capture"),
        "—",
    );
    append_tile_to_grid(&grid, &cam_tile, 150);
    append_tile_to_grid(&grid, &mic_tile, 150);

    let kill_list = build_list();
    let kill_row = build_list_row(
        Some("camera-disabled-symbolic"),
        tr(loc, "硬件级屏蔽 USB 摄像头", "Block USB Cameras (uvcvideo)"),
        Some(tr(
            loc,
            "写入独立 modprobe 黑名单并卸载 uvcvideo 模块。",
            "Install isolated 98-niridesk-camera-block.conf and unload uvcvideo.",
        )),
        false,
    );
    let kill_sw = gtk4::Switch::builder()
        .valign(gtk4::Align::Center)
        .sensitive(!runtime.read_only_mode)
        .build();
    set_pointer(&kill_sw);
    kill_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        kill_row.title.upcast_ref()
    ])]);
    kill_row.trailing.append(&kill_sw);
    kill_list.append(&kill_row.root);

    let holders_list = build_list();

    body.append(&grid);
    body.append(&kill_list);
    body.append(&holders_list);

    let suppress_sw = Rc::new(Cell::new(false));
    let mic_muted_state = Rc::new(Cell::new(false));

    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let cv = cam_val;
        let mv = mic_val;
        let ksw = kill_sw.clone();
        let sup = Rc::clone(&suppress_sw);
        let mm = Rc::clone(&mic_muted_state);
        let mm_btn = mic_mute_btn.clone();
        let hl = holders_list;
        Rc::new(move || {
            let cv_d = cv.clone();
            let mv_d = mv.clone();
            let ksw_d = ksw.clone();
            let sup_d = Rc::clone(&sup);
            let mm_d = Rc::clone(&mm);
            let mmb_d = mm_btn.clone();
            let hl_d = hl.clone();
            cd.spawn_scoped(&rt, probe_media_privacy_snapshot(), move |snap: MediaPrivacySnapshot| {
                clear_box_children(&hl_d);

                let cam_txt = match loc {
                    UiLocale::ZhCn => {
                        if snap.camera_blocked_persistent {
                            format!("已屏蔽 · {} 个占用", snap.active_camera_holders.len())
                        } else {
                            format!(
                                "{} 台设备 · {} 个占用",
                                snap.cameras.len(),
                                snap.active_camera_holders.len()
                            )
                        }
                    }
                    UiLocale::EnUs => {
                        if snap.camera_blocked_persistent {
                            format!("Blocked · {} active", snap.active_camera_holders.len())
                        } else {
                            format!(
                                "{} detected · {} active",
                                snap.cameras.len(),
                                snap.active_camera_holders.len()
                            )
                        }
                    }
                };
                cv_d.set_text(&cam_txt);

                let mic_txt = match loc {
                    UiLocale::ZhCn => format!(
                        "{} 条活跃 · {}",
                        snap.active_mic_streams.len(),
                        if snap.default_mic_muted { "已静音" } else { "未静音" }
                    ),
                    UiLocale::EnUs => format!(
                        "{} active · {}",
                        snap.active_mic_streams.len(),
                        if snap.default_mic_muted { "Muted" } else { "Live" }
                    ),
                };
                mv_d.set_text(&mic_txt);

                mm_d.set(snap.default_mic_muted);
                mmb_d.set_label(if snap.default_mic_muted {
                    tr(loc, "取消静音", "Unmute Mic")
                } else {
                    tr(loc, "静音麦克风", "Mute Mic")
                });

                sup_d.set(true);
                ksw_d.set_active(snap.camera_blocked_persistent);
                sup_d.set(false);

                let combined: Vec<_> = snap
                    .active_camera_holders
                    .iter()
                    .chain(snap.active_mic_streams.iter())
                    .collect();
                if combined.is_empty() {
                    hl_d.append(&build_empty_state(
                        "security-high-symbolic",
                        tr(loc, "当前无进程占用音视频设备", "No active camera or mic holders"),
                        tr(loc, "麦克风与摄像头均处于空闲状态。", "All capture devices are currently idle."),
                    ));
                } else {
                    for h in combined {
                        let icon = match h.kind {
                            MediaPrivacyKind::Camera => "camera-web-symbolic",
                            MediaPrivacyKind::Microphone => "audio-input-microphone-symbolic",
                        };
                        let sub = format!("PID {} · {}", h.pid, h.resource);
                        let row = build_list_row(Some(icon), &h.comm, Some(&sub), false);
                        row.title.add_css_class("nd-user-content");
                        if let Some(sub) = &row.subtitle {
                            sub.add_css_class("nd-user-content");
                        }
                        let badge = gtk4::Label::new(None);
                        badge.add_css_class("nd-badge");
                        set_badge_state(
                            &badge,
                            BadgeKind::Warn,
                            match h.kind {
                                MediaPrivacyKind::Camera => tr(loc, "摄像头", "Camera"),
                                MediaPrivacyKind::Microphone => tr(loc, "麦克风", "Mic"),
                            },
                        );
                        row.trailing.append(&badge);
                        hl_d.append(&row.root);
                    }
                }
            });
        })
    };

    {
        let rf = Rc::clone(&do_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let mm = Rc::clone(&mic_muted_state);
        let rf = Rc::clone(&do_refresh);
        mic_mute_btn.connect_clicked(move |_| {
            let target = !mm.get();
            let audio = rt.audio.clone();
            let cd_end = cd.clone();
            let rf_end = Rc::clone(&rf);
            cd.spawn_scoped(
                &rt,
                async move { audio.set_source_mute(None, target).await },
                move |res| match res {
                    Ok(()) => {
                        cd_end.toast(if target {
                            tr(loc, "已静音默认麦克风。", "Default microphone muted.")
                        } else {
                            tr(loc, "已取消默认麦克风静音。", "Default microphone unmuted.")
                        });
                        rf_end();
                    }
                    Err(e) => cd_end.toast(&e.to_string()),
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let sup = Rc::clone(&suppress_sw);
        let rf = Rc::clone(&do_refresh);
        kill_sw.connect_state_set(move |sw_ref, desired| {
            if sup.get() {
                return glib::Propagation::Proceed;
            }
            let sw_c = sw_ref.clone();
            let sup_c = Rc::clone(&sup);
            let rt_c = rt.clone();
            let cd_c = cd.clone();
            let rf_c = Rc::clone(&rf);
            let run_toggle = move |block: bool, sw_done: gtk4::Switch, sup_done: Rc<Cell<bool>>, rt_i: StudioRuntime, cd_i: DomainCoordinator, rf_i: Rc<dyn Fn()>| {
                let cd_end = cd_i.clone();
                cd_i.spawn_scoped(
                    &rt_i,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            set_camera_privacy_shield_via_polkit(block)
                        })
                        .await
                    },
                    move |r| match r {
                        Ok(Ok(())) => {
                            cd_end.toast(if block {
                                tr(loc, "已开启摄像头驱动级屏蔽。", "Camera privacy shield enabled.")
                            } else {
                                tr(loc, "已恢复摄像头驱动加载。", "Camera privacy shield disabled.")
                            });
                            rf_i();
                        }
                        Ok(Err(e)) => {
                            sup_done.set(true);
                            sw_done.set_active(!block);
                            sup_done.set(false);
                            cd_end.toast(&e.to_string());
                        }
                        Err(e) => {
                            sup_done.set(true);
                            sw_done.set_active(!block);
                            sup_done.set(false);
                            cd_end.toast(&e.to_string());
                        }
                    },
                );
            };
            if desired {
                let sw_revert = sw_c.clone();
                let sup_revert = Rc::clone(&sup_c);
                let rt_go = rt_c.clone();
                let cd_go = cd_c.clone();
                let rf_go = Rc::clone(&rf_c);
                sup_c.set(true);
                sw_c.set_active(false);
                sup_c.set(false);
                let sw_parent = sw_revert.clone();
                confirm_destructive(
                    Some(&sw_parent),
                    tr(loc, "屏蔽全部 USB 摄像头", "Block All USB Cameras"),
                    tr(
                        loc,
                        "将写入 98-niridesk-camera-block.conf 并尝试卸载 uvcvideo，可能中断正在进行的视频通话。",
                        "Write 98-niridesk-camera-block.conf and unload uvcvideo. Active video calls may disconnect.",
                    ),
                    tr(loc, "立即屏蔽", "Block"),
                    move || run_toggle(true, sw_revert, sup_revert, rt_go, cd_go, rf_go),
                );
                glib::Propagation::Stop
            } else {
                run_toggle(false, sw_c, sup_c, rt_c, cd_c, rf_c);
                glib::Propagation::Proceed
            }
        });
    }

    do_refresh();
    card
}
