//! Idle auto-lock, display power-off, and system suspend timer controls for Domain 6.
//!
//! - **What this file owns**:
//!   Builds the `"perf-power-timers"` card inside the `"power-usb"` sub-tab, persisting changes
//!   atomically to `power.json` under `runtime.perf_write_lock` and sending
//!   `DaemonRequest::ReloadPowerTimers` to `niridesk-shell`.
//! - **Explicitly does NOT touch**: Does not modify `logind.conf`, USB autosuspend rules
//!   (`hwmon_usb_power`), battery endurance profiles (`power_endurance_ui`), or wakeup sources.
//! - **Fault-isolation & safety boundaries**: Uses a bounded `400ms` IPC timeout so an unresponsive
//!   daemon surfaces a non-fatal "Reload Pending" badge instead of blocking the GTK thread; stays
//!   read-only when `runtime.read_only_mode` is set.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::state_root_dir;

use crate::domains::sanitize::sanitize_error_text;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, make_pill_button, set_badge_state,
    set_pill_active,
};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

const MAX_POWER_ERR_CHARS: usize = 200;

/// Format sanitized tooltip and toast text for power-timer IPC reload or disk save failures.
pub(super) fn format_power_timer_err(
    raw_err: &str,
    prefix_zh: &'static str,
    prefix_en: &'static str,
    loc: UiLocale,
) -> (String, String) {
    let safe = sanitize_error_text(raw_err, MAX_POWER_ERR_CHARS);
    let prefix = tr(loc, prefix_zh, prefix_en);
    let toast = if safe.is_empty() {
        prefix.to_string()
    } else {
        match loc {
            UiLocale::ZhCn => format!("{prefix}：{safe}"),
            UiLocale::EnUs => format!("{prefix}: {safe}"),
        }
    };
    (safe, toast)
}

pub(super) fn build_power_timers_card(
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
    let pwr_badge = gtk4::Label::new(Some(tr(loc, "空闲策略", "Idle Policy")));
    pwr_badge.add_css_class("nd-badge");
    pwr_badge.set_tooltip_text(Some("power.json"));
    pwr_actions.append(&pwr_badge);

    let persist_power: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let p_ref = Rc::clone(&power_state);
        let badge_w = pwr_badge.downgrade();
        Rc::new(move || {
            if rt.read_only_mode {
                return;
            }
            let snap = *p_ref.borrow();
            let lock = Arc::clone(&rt.perf_write_lock);
            let sock = rt.socket_path.clone();
            if let Some(badge) = badge_w.upgrade() {
                set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "保存中…", "Saving..."));
            }
            let badge_done = badge_w.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || {
                        write_json_atomic(&state_root_dir().join("power.json"), &snap)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                    let reload_err = match tokio::time::timeout(
                        Duration::from_millis(400),
                        IpcClient::send_oneshot(&sock, DaemonRequest::ReloadPowerTimers),
                    )
                    .await
                    {
                        Ok(Ok(_)) => None,
                        Ok(Err(e)) => Some(e.to_string()),
                        Err(_) => Some("daemon reload timed out".to_string()),
                    };
                    Ok::<_, String>(reload_err)
                },
                move |res| match res {
                    Ok(None) => {
                        if let Some(b) = badge_done.upgrade() {
                            set_badge_state(&b, BadgeKind::Ok, tr(loc, "已保存", "Saved"));
                            b.set_tooltip_text(Some("power.json"));
                        }
                    }
                    Ok(Some(err)) => {
                        let (safe_err, toast_msg) = format_power_timer_err(
                            &err,
                            "电源策略已写入，但通知桌面守护重载失败",
                            "Saved power policy, but daemon timer reload failed",
                            loc,
                        );
                        if let Some(b) = badge_done.upgrade() {
                            set_badge_state(
                                &b,
                                BadgeKind::Warn,
                                tr(loc, "已保存（待重载）", "Saved (Reload Pending)"),
                            );
                            b.set_tooltip_text(
                                (!safe_err.is_empty()).then_some(safe_err.as_str()),
                            );
                        }
                        coord_done.toast(&toast_msg);
                    }
                    Err(err) => {
                        let (safe_err, toast_msg) = format_power_timer_err(
                            &err,
                            "保存空闲电源策略失败",
                            "Failed saving idle power policy",
                            loc,
                        );
                        if let Some(b) = badge_done.upgrade() {
                            set_badge_state(
                                &b,
                                BadgeKind::Err,
                                tr(loc, "保存失败", "Save Failed"),
                            );
                            b.set_tooltip_text(
                                (!safe_err.is_empty()).then_some(safe_err.as_str()),
                            );
                        }
                        coord_done.toast(&toast_msg);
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
    lbl.set_width_chars(19);
    lbl.set_xalign(0.0);
    row.append(&lbl);

    let pills_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    // Store weak button refs so click closures never form N-way strong GTK self-cycles.
    let btns: Rc<Vec<(u32, glib::WeakRef<gtk4::Button>)>> = {
        let mut raw = Vec::with_capacity(options.len());
        let mut weak = Vec::with_capacity(options.len());
        for &(mins, zh_t, en_t) in options {
            let b = make_pill_button(tr(locale, zh_t, en_t), mins == current_val);
            if read_only_mode {
                b.set_sensitive(false);
                b.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            }
            pills_flow.insert(&b, -1);
            if let Some(child) = pills_flow.last_child() {
                child.set_focusable(false);
            }
            weak.push((mins, b.downgrade()));
            raw.push((mins, b));
        }
        let weak_rc = Rc::new(weak);
        let cb = Rc::new(on_select);
        for (mins, btn) in raw {
            let target = mins;
            let all_b = Rc::clone(&weak_rc);
            let cb_c = Rc::clone(&cb);
            btn.connect_clicked(move |_| {
                for (m, b_weak) in all_b.iter() {
                    if let Some(b) = b_weak.upgrade() {
                        set_pill_active(&b, *m == target);
                    }
                }
                cb_c(target);
            });
        }
        weak_rc
    };
    let _ = btns;
    row.append(&pills_flow);
    row
}
