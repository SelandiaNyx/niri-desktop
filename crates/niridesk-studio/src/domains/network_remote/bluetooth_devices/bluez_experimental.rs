//! BlueZ Experimental battery-reporting toggle row (`"net-bluetooth"`) with initial probe,
//! jump link to `"perf-wireless-battery"`, and Polkit-confirmed `bluetooth.service` restart.
//!
//! - **Safety & lifecycle**: Stores only `glib::WeakRef` handles inside `apply_bluez_exp_ui`,
//!   async callbacks, and confirmation dialog closures to prevent strong GTK widget reference
//!   cycles. Sanitizes backend error text with the canonical 17-char Bidi/BOM/ZWSP + control-char
//!   filter before rendering tooltips or toast messages.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    BluetoothSnapshot, BluezClient, SystemOpsError, probe_bluez_experimental,
    set_bluez_experimental_via_polkit,
};

use super::super::super::performance_gaming::wireless_battery::bluez_experimental_status_copy;
use super::super::{confirm_destructive_with_cancel, confirm_suggested};
use super::BtUiRendererWeakSlot;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, make_pill_button, set_badge_state,
    set_pointer,
};
use crate::runtime::StudioRuntime;

/// Maximum visible Unicode scalar values for sanitized BlueZ error tooltips and toasts.
const BLUEZ_ERROR_MAX_CHARS: usize = 200;

/// Canonical 17-char set of Unicode Bidi overrides/isolates/marks, zero-width format chars,
/// Word Joiner, and BOM that bypass `char::is_control()`.
const fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Whitespace-first bounded sanitization for backend errors shown in GTK tooltips or toasts.
fn sanitize_bluez_error_or_unknown(raw: &str, loc: UiLocale) -> String {
    let mut out = String::with_capacity(raw.len().min(BLUEZ_ERROR_MAX_CHARS.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse CR/LF/TAB and Unicode whitespace BEFORE checking `is_control()`.
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if is_bidi_or_format_char(ch) || ch.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > BLUEZ_ERROR_MAX_CHARS {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        while out_len >= BLUEZ_ERROR_MAX_CHARS && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }

    if out.is_empty() {
        tr(loc, "未知错误", "unknown error").to_string()
    } else {
        out
    }
}

/// Build and wire the 1-line BlueZ Experimental battery reporting toggle + Battery Hub jump row.
pub(super) fn build_and_wire_bluez_experimental_row(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    render_bt_weak: &BtUiRendererWeakSlot,
    loc: UiLocale,
) -> gtk4::Box {
    let bluez_exp_list = build_list();
    let bluez_exp_row = build_list_row(
        Some("battery-good-symbolic"),
        tr(
            loc,
            "蓝牙电量报告 (BlueZ 实验协议)",
            "Bluetooth Battery Reporting (BlueZ Experimental)",
        ),
        None,
        false,
    );

    let bluez_exp_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    bluez_exp_badge.add_css_class("nd-badge");
    bluez_exp_badge.set_valign(gtk4::Align::Center);

    let bluez_exp_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .visible(false)
        .valign(gtk4::Align::Center)
        .build();
    bluez_exp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bluez_exp_row.title.upcast_ref()
    ])]);
    set_pointer(&bluez_exp_switch);

    let wireless_hub_btn = make_pill_button(tr(loc, "无线电量中心", "Battery Hub"), false);
    wireless_hub_btn.set_valign(gtk4::Align::Center);
    wireless_hub_btn.set_tooltip_text(Some(tr(
        loc,
        "前往性能与硬件工作台查看全部无线外设电量",
        "Open Wireless Device Batteries in Performance & Hardware",
    )));
    {
        let coord_jump = coord.clone();
        wireless_hub_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }

    bluez_exp_row.trailing.append(&bluez_exp_badge);
    bluez_exp_row.trailing.append(&bluez_exp_switch);
    bluez_exp_row.trailing.append(&wireless_hub_btn);
    bluez_exp_list.append(&bluez_exp_row.root);

    let syncing_bluez_exp = Rc::new(Cell::new(false));
    let busy_bluez_exp = Rc::new(Cell::new(false));
    let apply_bluez_exp_ui: Rc<dyn Fn(Option<bool>)> = {
        let rt_c = runtime.clone();
        // Hold weak widget handles so `bluez_exp_switch.connect_state_set` cannot form a strong
        // GTK reference cycle back to `bluez_exp_switch` or `bluez_exp_badge`.
        let badge_w = bluez_exp_badge.downgrade();
        let sw_w = bluez_exp_switch.downgrade();
        let sync_c = Rc::clone(&syncing_bluez_exp);
        let busy_c = Rc::clone(&busy_bluez_exp);
        Rc::new(move |state: Option<bool>| {
            let (kind, txt, tip) = bluez_experimental_status_copy(state, loc);
            if let Some(badge_c) = badge_w.upgrade() {
                set_badge_state(&badge_c, kind, txt);
                badge_c.set_tooltip_text(Some(tip));
            }
            if let Some(sw_c) = sw_w.upgrade() {
                sync_c.set(true);
                let on = state == Some(true);
                sw_c.set_active(on);
                sw_c.set_state(on);
                sync_c.set(false);

                sw_c.set_visible(state.is_some());
                sw_c.set_sensitive(!rt_c.read_only_mode && state.is_some() && !busy_c.get());
                if rt_c.read_only_mode {
                    sw_c.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    sw_c.set_tooltip_text(Some(tip));
                }
            }
        })
    };
    {
        let apply_init = Rc::clone(&apply_bluez_exp_ui);
        let badge_init_w = bluez_exp_badge.downgrade();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_bluez_experimental)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| match res {
                Ok(state) => apply_init(state),
                Err(err) => {
                    apply_init(None);
                    if let Some(badge_init) = badge_init_w.upgrade() {
                        set_badge_state(
                            &badge_init,
                            BadgeKind::Warn,
                            tr(loc, "探测失败", "Probe Failed"),
                        );
                        let safe_err = sanitize_bluez_error_or_unknown(&err, loc);
                        badge_init.set_tooltip_text(Some(&safe_err));
                    }
                }
            },
        );
    }
    {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let sync_c = Rc::clone(&syncing_bluez_exp);
        let busy_c = Rc::clone(&busy_bluez_exp);
        let apply_c = Rc::clone(&apply_bluez_exp_ui);
        let bt_slot_c = render_bt_weak.clone();

        bluez_exp_switch.connect_state_set(move |sw, desired| {
            if sync_c.get() {
                return glib::Propagation::Proceed;
            }
            if rt_run.read_only_mode || busy_c.get() {
                return glib::Propagation::Stop;
            }

            let (heading, body, accept) = if desired {
                (
                    tr(
                        loc,
                        "开启蓝牙电量报告并重启蓝牙服务？",
                        "Enable Bluetooth Battery Reporting?",
                    ),
                    tr(
                        loc,
                        "将通过 Polkit 更新 BlueZ 配置并重启 bluetooth.service，期间已连接的蓝牙耳机、键鼠会短暂断开后重连。是否继续？",
                        "Updates BlueZ configuration via Polkit and restarts bluetooth.service. Connected Bluetooth audio/peripherals will briefly disconnect. Continue?",
                    ),
                    tr(loc, "授权并重启", "Authorize & Restart"),
                )
            } else {
                (
                    tr(
                        loc,
                        "关闭蓝牙电量报告并重启蓝牙服务？",
                        "Disable Bluetooth Battery Reporting?",
                    ),
                    tr(
                        loc,
                        "将通过 Polkit 关闭 BlueZ 实验协议并重启 bluetooth.service，期间已连接的蓝牙设备会短暂断开。是否继续？",
                        "Disables BlueZ experimental mode via Polkit and restarts bluetooth.service. Connected Bluetooth devices will briefly disconnect. Continue?",
                    ),
                    tr(loc, "关闭并重启", "Disable & Restart"),
                )
            };

            let sync_run = Rc::clone(&sync_c);
            let busy_run = Rc::clone(&busy_c);
            let coord_inner = coord_run.clone();
            let rt_inner = rt_run.clone();
            let apply_inner = Rc::clone(&apply_c);
            let bt_slot_inner = bt_slot_c.clone();
            let sw_run_w = sw.downgrade();
            let sync_cancel = Rc::clone(&sync_c);
            let sw_cancel_w = sw.downgrade();
            let run_toggle = move || {
                if rt_inner.read_only_mode || busy_run.get() {
                    return;
                }
                busy_run.set(true);
                if let Some(sw_run) = sw_run_w.upgrade() {
                    sw_run.set_sensitive(false);
                }

                let sync_done = Rc::clone(&sync_run);
                let busy_done = Rc::clone(&busy_run);
                let coord_done = coord_inner.clone();
                let apply_done = Rc::clone(&apply_inner);
                let bt_slot_done = bt_slot_inner.clone();
                let sw_done_w = sw_run_w.clone();

                coord_inner.spawn_scoped(
                    &rt_inner,
                    async move {
                        let op_res = tokio::task::spawn_blocking(move || {
                            set_bluez_experimental_via_polkit(desired)
                        })
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))
                        .and_then(|r| r);

                        let fresh_exp = tokio::task::spawn_blocking(probe_bluez_experimental)
                            .await
                            .map_err(|e| e.to_string());
                        let op_ok = op_res.is_ok();
                        let fresh_bt = if op_ok {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            match BluezClient::connect_system().await {
                                Ok(bz) => bz.snapshot().await.map_err(|e| e.to_string()),
                                Err(e) => Err(e.to_string()),
                            }
                        } else {
                            Ok(BluetoothSnapshot::default())
                        };
                        (op_res, fresh_exp, op_ok.then_some(fresh_bt))
                    },
                    move |(op_res, fresh_exp, fresh_bt)| {
                        busy_done.set(false);
                        match op_res {
                            Ok(()) => {
                                let msg = if desired {
                                    tr(
                                        loc,
                                        "已开启蓝牙电量报告 (BlueZ 实验协议) 并重启蓝牙服务。",
                                        "Enabled Bluetooth battery reporting (BlueZ Experimental).",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "已关闭蓝牙电量报告 (BlueZ 实验协议)。",
                                        "Disabled Bluetooth battery reporting (BlueZ Experimental).",
                                    )
                                };
                                coord_done.toast(msg);
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => {
                                if let Some(sw_done) = sw_done_w.upgrade() {
                                    sync_done.set(true);
                                    sw_done.set_active(!desired);
                                    sw_done.set_state(!desired);
                                    sync_done.set(false);
                                }
                                coord_done.toast(tr(
                                    loc,
                                    "已取消 Polkit 授权，蓝牙电量配置未变更。",
                                    "Polkit authentication cancelled; BlueZ setting unchanged.",
                                ));
                            }
                            Err(err) => {
                                if let Some(sw_done) = sw_done_w.upgrade() {
                                    sync_done.set(true);
                                    sw_done.set_active(!desired);
                                    sw_done.set_state(!desired);
                                    sync_done.set(false);
                                }
                                let safe_err =
                                    sanitize_bluez_error_or_unknown(&err.to_string(), loc);
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("更新蓝牙电量协议失败：{safe_err}"),
                                    UiLocale::EnUs => {
                                        format!(
                                            "Failed updating BlueZ experimental setting: {safe_err}"
                                        )
                                    }
                                };
                                coord_done.toast(&msg);
                            }
                        }
                        match fresh_exp {
                            Ok(state) => apply_done(state),
                            Err(err) => {
                                let safe_err = sanitize_bluez_error_or_unknown(&err, loc);
                                coord_done.toast(&match loc {
                                    UiLocale::ZhCn => format!("重新探测 BlueZ 状态失败：{safe_err}"),
                                    UiLocale::EnUs => {
                                        format!("Failed re-probing BlueZ state: {safe_err}")
                                    }
                                });
                            }
                        }
                        if let Some(bt_res) = fresh_bt {
                            match bt_res {
                                Ok(bt_snap) => {
                                    let render_fn = bt_slot_done
                                        .upgrade()
                                        .and_then(|s| s.borrow().clone());
                                    if let Some(render_bt) = render_fn {
                                        render_bt(&bt_snap);
                                    }
                                }
                                Err(err) => {
                                    let safe_err = sanitize_bluez_error_or_unknown(&err, loc);
                                    coord_done.toast(&match loc {
                                        UiLocale::ZhCn => {
                                            format!("刷新蓝牙设备列表失败：{safe_err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!(
                                                "Failed refreshing Bluetooth devices: {safe_err}"
                                            )
                                        }
                                    });
                                }
                            }
                        }
                    },
                );
            };
            let on_cancel = move || {
                if let Some(sw_cancel) = sw_cancel_w.upgrade() {
                    sync_cancel.set(true);
                    sw_cancel.set_active(!desired);
                    sw_cancel.set_state(!desired);
                    sync_cancel.set(false);
                }
            };
            if desired {
                confirm_suggested(Some(sw), heading, body, accept, loc, run_toggle, on_cancel);
            } else {
                confirm_destructive_with_cancel(
                    Some(sw),
                    heading,
                    body,
                    accept,
                    loc,
                    run_toggle,
                    on_cancel,
                );
            }
            glib::Propagation::Stop
        });
    }

    bluez_exp_list
}
