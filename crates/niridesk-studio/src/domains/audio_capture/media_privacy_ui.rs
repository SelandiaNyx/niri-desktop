//! Card `"audio-privacy-shield"` — Live microphone/camera occupancy audit, global mic mute,
//! and persistent hardware-level `uvcvideo` camera privacy kill-switch.
//!
//! - **What this file owns**:
//!   - 2-column camera & microphone posture tile grid.
//!   - One-click mute for the exact default microphone in the shared audio graph.
//!   - Persistent `uvcvideo` camera block switch (`/etc/modprobe.d/98-niridesk-camera-block.conf`).
//!   - Active camera/mic process holder list with `.nd-user-content` names.
//! - **Explicitly does NOT own**: Mixer volumes/profiles (`devices_profiles.rs`) or screencast
//!   privacy layer rules (`screencast_control.rs`).
//! - **Safety invariants**: Blocking `uvcvideo` prompts `confirm_destructive` and reverts the
//!   switch cleanly on cancel/error; never blocks the GTK main thread; all async/refresh closures
//!   capture `glib::WeakRef` widget handles to avoid strong reference cycles; external process/path
//!   labels and error messages strip the canonical 17 invisible/Bidi/BOM/ZWSP marks and C0/C1/DEL
//!   control chars while preserving `.nd-user-content` tagging.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    MediaPrivacyKind, MediaPrivacySnapshot, probe_media_privacy_snapshot,
    set_camera_privacy_shield_via_polkit,
};
use niridesk_sys::{AudioSnapshot, audio::AudioAction};

use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_empty_state, build_list,
    build_list_row, build_section_card, build_tile_grid, clear_box_children, confirm_destructive,
    make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

const MAX_HOLDER_LABEL_CHARS: usize = 96;
const MAX_ERROR_TOAST_CHARS: usize = 200;

/// Collapse `\r`, `\n`, `\t`, and Unicode whitespace before stripping C0/C1/DEL controls and the
/// canonical 17 invisible/Bidi/BOM/ZWSP characters, bounded to `max_chars` scalar values.
///
/// Kept local (delegating the canonical 17-char Bidi predicate to `niridesk_sys::text_sanitize`)
/// because whitespace immediately before a literal `'…'` is suppressed (`pending_space && ch != '…'`).
fn sanitize_privacy_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need_space = pending_space && ch != '…';
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            out.push(' ');
            out_len += 1;
        }
        pending_space = false;
        out.push(ch);
        out_len += 1;
    }

    if !truncated {
        return out;
    }
    while out_len >= max_chars && out.pop().is_some() {
        out_len -= 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

fn format_privacy_error(raw: &str, loc: UiLocale) -> String {
    let cleaned = sanitize_privacy_text(raw, MAX_ERROR_TOAST_CHARS);
    let body = if cleaned.is_empty() {
        tr(loc, "未知错误", "unknown error").to_string()
    } else {
        cleaned
    };
    match loc {
        UiLocale::ZhCn => format!("操作失败：{body}"),
        UiLocale::EnUs => format!("Action failed: {body}"),
    }
}

fn mic_status(loc: UiLocale, count: usize, snap: &AudioSnapshot) -> String {
    let status = match snap.active_source().map(|source| source.muted) {
        None => tr(loc, "无默认麦克风", "No default mic"),
        Some(true) => tr(loc, "默认麦克风已静音", "Default mic muted"),
        Some(false) => tr(loc, "默认麦克风未静音", "Default mic unmuted"),
    };
    format!("{count} {} · {status}", tr(loc, "条活跃", "active"))
}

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
    shared: &super::AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "麦克风与摄像头隐私护盾", "Mic & Camera Privacy Shield"),
        Some(tr(
            loc,
            "查看哪些进程在录音或使用摄像头。静音仅影响默认麦克风，其他输入设备仍可录音。",
            "Review camera and recording activity. Muting applies only to the default microphone. Other inputs can still record.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    let mic_mute_btn = make_pill_button(tr(loc, "静音麦克风", "Mute Mic"), false);
    mic_mute_btn.set_sensitive(false);
    actions.append(&refresh_btn);
    actions.append(&mic_mute_btn);

    let grid = build_tile_grid(2);
    let (cam_tile, cam_val) = make_stat_tile(
        tr(loc, "V4L2 摄像头状态", "V4L2 Cameras"),
        tr(loc, "检测中…", "Probing…"),
    );
    let (mic_tile, mic_val) = make_stat_tile(tr(loc, "ALSA 录音通道", "Mic Capture"), "—");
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
    kill_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[kill_row
        .title
        .upcast_ref()])]);
    kill_row.trailing.append(&kill_sw);
    kill_list.append(&kill_row.root);

    let holders_list = build_list();

    body.append(&grid);
    body.append(&kill_list);
    body.append(&holders_list);

    let suppress_sw = Rc::new(Cell::new(false));
    let mic_count = Rc::new(Cell::new(0usize));
    let dispatch = super::routing_action::AudioDispatch::new(shared, runtime, coord, loc);
    {
        let weak = mic_mute_btn.downgrade();
        let value = mic_val.downgrade();
        let count = Rc::clone(&mic_count);
        let writable = dispatch.writable();
        shared.on_snapshot(Rc::new(move |snap| {
            if let Some(button) = weak.upgrade() {
                button.set_sensitive(
                    writable && snap.prepare_audio(AudioAction::ToggleInput).is_ok(),
                );
                button.set_label(match snap.active_source().map(|src| src.muted) {
                    None => tr(loc, "无默认麦克风", "No default mic"),
                    Some(true) => tr(loc, "取消静音", "Unmute Mic"),
                    Some(false) => tr(loc, "静音麦克风", "Mute Mic"),
                });
            }
            if let Some(value) = value.upgrade() {
                value.set_text(&mic_status(loc, count.get(), snap));
            }
        }));
    }
    mic_mute_btn
        .connect_clicked(move |_| dispatch.submit(dispatch.prepare(AudioAction::ToggleInput)));

    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        // Downgrade all GTK handles so `mic_mute_btn` / `kill_sw` -> `do_refresh` -> widget
        // never forms a strong reference cycle and destroyed cards are never retained.
        let cv_w = cam_val.downgrade();
        let mv_w = mic_val.downgrade();
        let ksw_w = kill_sw.downgrade();
        let sup = Rc::clone(&suppress_sw);
        let current = shared.feed().current;
        let seq = Rc::new(Cell::new(0u64));
        let hl_w = holders_list.downgrade();
        Rc::new(move || {
            let cv_d = cv_w.clone();
            let mv_d = mv_w.clone();
            let ksw_d = ksw_w.clone();
            let sup_d = Rc::clone(&sup);
            let current = Rc::clone(&current);
            let count = Rc::clone(&mic_count);
            let seq = Rc::clone(&seq);
            let request = seq.get().wrapping_add(1);
            seq.set(request);
            let hl_d = hl_w.clone();
            cd.spawn_scoped(
                &rt,
                probe_media_privacy_snapshot(),
                move |snap: MediaPrivacySnapshot| {
                    if seq.get() != request {
                        return;
                    }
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
                    if let Some(cv) = cv_d.upgrade() {
                        cv.set_text(&cam_txt);
                    }

                    count.set(snap.active_mic_streams.len());
                    if let Some(mv) = mv_d.upgrade() {
                        mv.set_text(&mic_status(loc, count.get(), &current.borrow()));
                    }
                    if let Some(ksw) = ksw_d.upgrade() {
                        sup_d.set(true);
                        ksw.set_active(snap.camera_blocked_persistent);
                        sup_d.set(false);
                    }

                    let Some(hl) = hl_d.upgrade() else {
                        return;
                    };
                    clear_box_children(&hl);

                    let combined: Vec<_> = snap
                        .active_camera_holders
                        .iter()
                        .chain(snap.active_mic_streams.iter())
                        .collect();
                    if combined.is_empty() {
                        hl.append(&build_empty_state(
                            "security-high-symbolic",
                            tr(
                                loc,
                                "当前无进程占用音视频设备",
                                "No active camera or mic holders",
                            ),
                            tr(
                                loc,
                                "麦克风与摄像头均处于空闲状态。",
                                "All capture devices are currently idle.",
                            ),
                        ));
                    } else {
                        for h in combined {
                            let icon = match h.kind {
                                MediaPrivacyKind::Camera => "camera-web-symbolic",
                                MediaPrivacyKind::Microphone => "audio-input-microphone-symbolic",
                            };
                            let safe_comm = {
                                let c = sanitize_privacy_text(&h.comm, MAX_HOLDER_LABEL_CHARS);
                                if c.is_empty() {
                                    format!("pid-{}", h.pid)
                                } else {
                                    c
                                }
                            };
                            let safe_res = {
                                let r = sanitize_privacy_text(&h.resource, MAX_HOLDER_LABEL_CHARS);
                                if r.is_empty() { "—".to_string() } else { r }
                            };
                            let sub = format!("PID {} · {}", h.pid, safe_res);
                            let row = build_list_row(Some(icon), &safe_comm, Some(&sub), false);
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
                            hl.append(&row.root);
                        }
                    }
                },
            );
        })
    };

    {
        let rf = Rc::clone(&do_refresh);
        refresh_btn.connect_clicked(move |_| rf());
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
            let sw_w = sw_ref.downgrade();
            let sup_c = Rc::clone(&sup);
            let rt_c = rt.clone();
            let cd_c = cd.clone();
            let rf_c = Rc::clone(&rf);
            let run_toggle = move |block: bool, sw_done_w: glib::WeakRef<gtk4::Switch>, sup_done: Rc<Cell<bool>>, rt_i: StudioRuntime, cd_i: DomainCoordinator, rf_i: Rc<dyn Fn()>| {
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
                            if let Some(sw_done) = sw_done_w.upgrade() {
                                sup_done.set(true);
                                sw_done.set_active(!block);
                                sup_done.set(false);
                            }
                            cd_end.toast(&format_privacy_error(&e.to_string(), loc));
                        }
                        Err(e) => {
                            if let Some(sw_done) = sw_done_w.upgrade() {
                                sup_done.set(true);
                                sw_done.set_active(!block);
                                sup_done.set(false);
                            }
                            cd_end.toast(&format_privacy_error(&e.to_string(), loc));
                        }
                    },
                );
            };
            if desired {
                let sup_revert = Rc::clone(&sup_c);
                let rt_go = rt_c.clone();
                let cd_go = cd_c.clone();
                let rf_go = Rc::clone(&rf_c);
                sup_c.set(true);
                sw_ref.set_active(false);
                sup_c.set(false);
                confirm_destructive(
                    Some(sw_ref),
                    tr(loc, "屏蔽全部 USB 摄像头", "Block All USB Cameras"),
                    tr(
                        loc,
                        "将写入 98-niridesk-camera-block.conf 并尝试卸载 uvcvideo，可能中断正在进行的视频通话。",
                        "Write 98-niridesk-camera-block.conf and unload uvcvideo. Active video calls may disconnect.",
                    ),
                    tr(loc, "立即屏蔽", "Block"),
                    move || run_toggle(true, sw_w, sup_revert, rt_go, cd_go, rf_go),
                );
                glib::Propagation::Stop
            } else {
                run_toggle(false, sw_w, sup_c, rt_c, cd_c, rf_c);
                glib::Propagation::Proceed
            }
        });
    }

    do_refresh();
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_privacy_text_strips_canonical_17_bidi_and_controls() {
        let hostile = "  \u{202E}obs\r\n\t\u{00A0}studio\x07\x1b!\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\x7f  ";
        let clean = sanitize_privacy_text(hostile, 64);
        assert_eq!(clean, "obs studio!");
        assert_eq!(sanitize_privacy_text("\r\n\t\u{202E}\x00\u{200B}", 32), "");
        assert_eq!(sanitize_privacy_text("ab", 1), "…");
        assert_eq!(sanitize_privacy_text("alpha beta gamma", 6), "alpha…");
    }

    #[test]
    fn format_privacy_error_falls_back_and_strips_bidi() {
        for loc in UiLocale::ALL {
            let empty = format_privacy_error("\u{202E}\r\n\t\x00", loc);
            let fallback = match loc {
                UiLocale::ZhCn => "未知错误",
                UiLocale::EnUs => "unknown error",
            };
            assert!(empty.contains(fallback));

            let noisy = format_privacy_error("bad\u{2066}\n\x1bboom", loc);
            assert!(
                !noisy.contains('\u{2066}') && !noisy.contains('\n') && !noisy.contains('\x1b')
            );
        }
    }
}
