//! systemd service row builder, lifecycle action buttons, toast formatters & confirmation copy.
//!
//! - **What this file owns**: `populate_systemd_rows`, `make_systemd_action_button`,
//!   `format_unit_action_toast`, and `build_systemd_confirm_copy`.
//! - **Does NOT own**: Card header/search wiring (`units_card.rs`), enablement badge helpers
//!   (`inspector_and_badges.rs`), or boot timing profiler (`boot_profile.rs`).
//! - **Safety boundaries**: Enforces critical-unit stop/disable protection, session-fatal restart
//!   blocking, `read_only_mode`, `confirm_destructive`, `WeakRef` badge/button captures, and
//!   Bidi/control sanitization on display/error text while keeping raw `svc.unit` for RPC calls.

use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemdServiceInfo, SystemdUnitAction, control_systemd_unit,
    is_protected_critical_system_unit, is_restart_fatal_system_unit, lookup_unit_enablement,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use crate::i18n_helpers::{localize_systemd_description, localize_systemd_unit_label};
use crate::runtime::StudioRuntime;

use super::super::{LogJumpFn, RefreshWeakSlot};
use super::inspector_and_badges::{build_unit_inspector_button, enablement_badge_spec};

const MAX_UNIT_CHARS: usize = 128;
const MAX_ERR_CHARS: usize = 160;

/// Canonical 17-char Unicode Bidi/ZWSP/WJ/BOM + whitespace-first control sanitizer.
fn sanitize_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut len, mut sp, mut trunc) = (0_usize, false, false);
    for ch in raw.chars() {
        let bidi = matches!(
            ch,
            '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
                | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
        );
        if ch.is_whitespace() { sp |= !out.is_empty(); }
        else if !ch.is_control() && !bidi {
            if len.saturating_add(usize::from(sp) + 1) > max_chars { trunc = true; break; }
            if std::mem::take(&mut sp) { out.push(' '); len += 1; }
            out.push(ch); len += 1;
        }
    }
    if trunc {
        while len >= max_chars && out.pop().is_some() { len -= 1; }
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn populate_systemd_rows(
    container: &gtk4::Box,
    services: &[SystemdServiceInfo],
    enablement_map: &HashMap<String, String>,
    enablement_loaded: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    reload_slot: &RefreshWeakSlot,
    jump_to_logs: &LogJumpFn,
    locale: UiLocale,
) {
    clear_box_children(container);
    if services.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未找到匹配的 systemd 服务单元。",
            "No matching systemd units found.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    const MAX_VISIBLE_UNITS: usize = 28;
    let units_list = build_list();
    for svc in services.iter().take(MAX_VISIBLE_UNITS) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let hdr_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let unit_raw_clean = sanitize_text(&svc.unit, MAX_UNIT_CHARS);
        let unit_disp = sanitize_text(&localize_systemd_unit_label(&unit_raw_clean, locale), MAX_UNIT_CHARS);
        let unit_disp = if unit_disp.is_empty() { tr(locale, "服务单元", "Service unit").to_string() } else { unit_disp };
        let u_lbl = gtk4::Label::new(Some(&unit_disp));
        u_lbl.add_css_class("nd-row-title");
        u_lbl.add_css_class("nd-user-content");
        u_lbl.set_halign(gtk4::Align::Start);
        if !unit_raw_clean.is_empty() { u_lbl.set_tooltip_text(Some(&unit_raw_clean)); }
        configure_ellipsize(&u_lbl, 28);
        hdr_line.append(&u_lbl);

        let is_active = svc.active_state == "active";
        let state_badge = gtk4::Label::new(None);
        if is_active {
            set_badge_state(&state_badge, BadgeKind::Ok, tr(locale, "运行中", "Active"));
        } else if svc.active_state == "failed" {
            set_badge_state(&state_badge, BadgeKind::Err, tr(locale, "失败", "Failed"));
        } else {
            set_badge_state(
                &state_badge,
                BadgeKind::Neutral,
                tr(locale, "未运行", "Inactive"),
            );
        }
        hdr_line.append(&state_badge);

        let raw_enable_state = lookup_unit_enablement(enablement_map, &svc.unit);
        let (en_kind, en_text, is_enabled_state, non_toggle_reason) =
            enablement_badge_spec(raw_enable_state, enablement_loaded, locale);
        let enable_badge = gtk4::Label::new(None);
        set_badge_state(&enable_badge, en_kind, en_text);
        hdr_line.append(&enable_badge);

        let is_protected = !svc.user_scope && is_protected_critical_system_unit(&svc.unit);
        if is_protected {
            let prot_badge = gtk4::Label::new(None);
            set_badge_state(
                &prot_badge,
                BadgeKind::Warn,
                tr(locale, "核心保护", "Protected"),
            );
            prot_badge.set_tooltip_text(Some(tr(
                locale,
                "系统核心引导或会话关键单元受保护，禁止停止或禁用。",
                "Critical system or session unit is protected against Stop and Disable.",
            )));
            hdr_line.append(&prot_badge);
        }

        let desc_raw_clean = sanitize_text(&svc.description, MAX_ERR_CHARS);
        let desc_txt = sanitize_text(&localize_systemd_description(&unit_raw_clean, &desc_raw_clean, locale), MAX_ERR_CHARS);
        let d_lbl = gtk4::Label::new(Some(&desc_txt));
        d_lbl.add_css_class("nd-caption");
        d_lbl.add_css_class("nd-user-content");
        d_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&d_lbl, 44);

        col.append(&hdr_line);
        col.append(&d_lbl);
        row.append(&col);

        let actions_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        actions_strip.set_valign(gtk4::Align::Center);

        let runtime_actions: &[SystemdUnitAction] = if is_active {
            &[SystemdUnitAction::Restart, SystemdUnitAction::Stop]
        } else {
            &[SystemdUnitAction::Start]
        };

        for &action in runtime_actions {
            let btn = make_systemd_action_button(
                svc, &unit_disp, action, is_protected, None, rt, &state_badge, &enable_badge, coord, reload_slot, locale,
            );
            actions_strip.append(&btn);
        }

        let enable_action = if is_enabled_state { SystemdUnitAction::Disable } else { SystemdUnitAction::Enable };
        let disable_reason = (!matches!(raw_enable_state, Some("enabled" | "enabled-runtime" | "disabled")))
            .then_some(non_toggle_reason)
            .flatten();
        let toggle_btn = make_systemd_action_button(
            svc, &unit_disp, enable_action, is_protected, disable_reason, rt, &state_badge, &enable_badge, coord, reload_slot, locale,
        );
        actions_strip.append(&toggle_btn);

        let logs_btn = make_pill_button(tr(locale, "日志", "Logs"), false);
        logs_btn.set_tooltip_text(Some(tr(
            locale,
            "在日志检视器中过滤并查看该服务单元日志",
            "Filter and inspect live journal logs for this unit",
        )));
        {
            let u = svc.unit.clone();
            let u_scope = svc.user_scope;
            let jump_c = Rc::clone(jump_to_logs);
            logs_btn.connect_clicked(move |_| jump_c(&u, u_scope));
        }
        actions_strip.append(&logs_btn);

        let def_btn = build_unit_inspector_button(
            &svc.unit,
            svc.user_scope,
            rt,
            coord,
            tr(locale, "定义", "Unit"),
            locale,
        );
        actions_strip.append(&def_btn);

        row.append(&actions_strip);
        units_list.append(&row);
    }
    container.append(&units_list);

    if services.len() > MAX_VISIBLE_UNITS {
        let extra = services.len() - MAX_VISIBLE_UNITS;
        let more_lbl = gtk4::Label::new(Some(&match locale {
            UiLocale::ZhCn => {
                format!("已显示前 {MAX_VISIBLE_UNITS} 项服务，另有 {extra} 项未展开，请使用上方搜索缩小范围。")
            }
            UiLocale::EnUs => {
                format!("Showing first {MAX_VISIBLE_UNITS} units (+{extra} more). Filter above to narrow results.")
            }
        }));
        more_lbl.add_css_class("nd-caption");
        more_lbl.set_halign(gtk4::Align::Start);
        more_lbl.set_xalign(0.0);
        more_lbl.set_wrap(true);
        container.append(&more_lbl);
    }
}

#[allow(clippy::too_many_arguments)]
fn make_systemd_action_button(
    svc: &SystemdServiceInfo,
    unit_disp: &str,
    action: SystemdUnitAction,
    is_protected: bool,
    static_block_reason: Option<&'static str>,
    rt: &StudioRuntime,
    state_badge: &gtk4::Label,
    enable_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    reload_slot: &RefreshWeakSlot,
    locale: UiLocale,
) -> gtk4::Button {
    let label_txt = match action {
        SystemdUnitAction::Start => tr(locale, "启动", "Start"),
        SystemdUnitAction::Restart => tr(locale, "重启", "Restart"),
        SystemdUnitAction::Stop => tr(locale, "停止", "Stop"),
        SystemdUnitAction::Enable => tr(locale, "设为自启", "Enable"),
        SystemdUnitAction::Disable => tr(locale, "禁用自启", "Disable"),
    };
    let b = gtk4::Button::with_label(label_txt);
    if action == SystemdUnitAction::Stop {
        b.add_css_class("nd-action-danger");
    } else {
        b.add_css_class("nd-pill-btn");
    }
    set_pointer(&b);

    let restart_fatal = !svc.user_scope
        && action == SystemdUnitAction::Restart
        && is_restart_fatal_system_unit(&svc.unit);
    let stop_or_disable_protected =
        is_protected && matches!(action, SystemdUnitAction::Stop | SystemdUnitAction::Disable);

    if rt.read_only_mode {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else if stop_or_disable_protected {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(
            locale,
            "关键系统或会话核心服务受保护，禁止停止或禁用以防系统崩溃。",
            "Critical system/session unit is protected; Stop and Disable are blocked.",
        )));
    } else if restart_fatal {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(
            locale,
            "重启消息总线或登录会话服务将立即中断当前图形桌面。",
            "Restarting the core bus or login manager would immediately terminate the active desktop.",
        )));
    } else if let Some(reason) = static_block_reason {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(reason));
    } else if !svc.user_scope {
        b.set_tooltip_text(Some(tr(
            locale,
            "通过 Polkit 管理员权限控制系统级服务单元",
            "Control this system unit via Polkit administrator authentication",
        )));
    }

    let unit_name = svc.unit.clone();
    let user_scope = svc.user_scope;
    let unit_disp = unit_disp.to_string();
    let rt_c = rt.clone();
    let rt_click = rt.clone();
    let state_b_w = state_badge.downgrade();
    let enable_b_w = enable_badge.downgrade();
    let coord_c = coord.clone();
    let slot_c = reload_slot.clone();

    let run_unit_action: Rc<dyn Fn(Option<gtk4::Button>)> = {
        let u_label = unit_disp.clone();
        Rc::new(move |btn_opt: Option<gtk4::Button>| {
            if let Some(b) = &btn_opt { b.set_sensitive(false); }
            let u = unit_name.clone();
            let ul = u_label.clone();
            let state_w = state_b_w.clone();
            let enable_w = enable_b_w.clone();
            let btn_done_w = btn_opt.as_ref().map(ObjectExt::downgrade);
            let coord_done = coord_c.clone();
            let slot_done = slot_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move { control_systemd_unit(&u, user_scope, action).await.map_err(|e| e.to_string()) },
                move |res| {
                    if let Some(b) = btn_done_w.as_ref().and_then(glib::WeakRef::upgrade) { b.set_sensitive(true); }
                    match res {
                        Ok(()) => {
                            match action {
                                SystemdUnitAction::Stop => if let Some(sb) = state_w.upgrade() {
                                    set_badge_state(&sb, BadgeKind::Neutral, tr(locale, "已停止", "Stopped"));
                                },
                                SystemdUnitAction::Start | SystemdUnitAction::Restart => if let Some(sb) = state_w.upgrade() {
                                    set_badge_state(&sb, BadgeKind::Ok, tr(locale, "运行中", "Active"));
                                },
                                SystemdUnitAction::Enable => if let Some(eb) = enable_w.upgrade() {
                                    set_badge_state(&eb, BadgeKind::Accent, tr(locale, "开机自启", "Enabled"));
                                },
                                SystemdUnitAction::Disable => if let Some(eb) = enable_w.upgrade() {
                                    set_badge_state(&eb, BadgeKind::Neutral, tr(locale, "已禁用", "Disabled"));
                                },
                            }
                            coord_done.toast(&format_unit_action_toast(action, &ul, locale));
                            if let Some(slot) = slot_done.upgrade() && let Some(ref f) = *slot.borrow() { f(); }
                        }
                        Err(err) => {
                            let err_clean = sanitize_text(&err, MAX_ERR_CHARS);
                            let tip = (!err_clean.is_empty()).then_some(err_clean.as_str());
                            let err_disp = tip.unwrap_or(tr(locale, "未知错误", "Unknown error"));
                            // Do NOT overwrite runtime `state_badge` when an enable/disable call fails.
                            if matches!(action, SystemdUnitAction::Enable | SystemdUnitAction::Disable) {
                                if let Some(eb) = enable_w.upgrade() { eb.set_tooltip_text(tip); }
                            } else if let Some(sb) = state_w.upgrade() {
                                set_badge_state(&sb, BadgeKind::Err, tr(locale, "失败", "Failed"));
                                sb.set_tooltip_text(tip);
                            }
                            coord_done.toast(&match locale {
                                UiLocale::ZhCn => format!("服务控制失败 ({ul})：{err_disp}"),
                                UiLocale::EnUs => format!("Service control failed ({ul}): {err_disp}"),
                            });
                        }
                    }
                },
            );
        })
    };

    let unit_for_confirm = unit_disp;
    let blocked_permanently = rt.read_only_mode
        || stop_or_disable_protected
        || restart_fatal
        || static_block_reason.is_some();

    b.connect_clicked(move |btn| {
        if rt_click.read_only_mode || blocked_permanently {
            return;
        }
        let needs_confirm =
            !user_scope || matches!(action, SystemdUnitAction::Stop | SystemdUnitAction::Disable);
        if needs_confirm {
            let btn_w = btn.downgrade();
            let run_c = Rc::clone(&run_unit_action);
            let (heading, body, accept_lbl) =
                build_systemd_confirm_copy(&unit_for_confirm, user_scope, action, locale);
            confirm_destructive(Some(btn), &heading, body, accept_lbl, move || run_c(btn_w.upgrade()));
        } else {
            run_unit_action(Some(btn.clone()));
        }
    });

    b
}

pub(super) fn format_unit_action_toast(
    action: SystemdUnitAction,
    unit_label: &str,
    locale: UiLocale,
) -> String {
    match (action, locale) {
        (SystemdUnitAction::Start, UiLocale::ZhCn) => format!("已启动服务：{unit_label}"),
        (SystemdUnitAction::Restart, UiLocale::ZhCn) => format!("已重启服务：{unit_label}"),
        (SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("已停止服务：{unit_label}"),
        (SystemdUnitAction::Enable, UiLocale::ZhCn) => format!("已开启自启：{unit_label}"),
        (SystemdUnitAction::Disable, UiLocale::ZhCn) => format!("已禁用自启：{unit_label}"),
        (SystemdUnitAction::Start, UiLocale::EnUs) => format!("Started {unit_label}"),
        (SystemdUnitAction::Restart, UiLocale::EnUs) => format!("Restarted {unit_label}"),
        (SystemdUnitAction::Stop, UiLocale::EnUs) => format!("Stopped {unit_label}"),
        (SystemdUnitAction::Enable, UiLocale::EnUs) => format!("Enabled at boot: {unit_label}"),
        (SystemdUnitAction::Disable, UiLocale::EnUs) => format!("Disabled at boot: {unit_label}"),
    }
}

pub(super) fn build_systemd_confirm_copy(
    unit_label: &str,
    user_scope: bool,
    action: SystemdUnitAction,
    locale: UiLocale,
) -> (String, &'static str, &'static str) {
    let heading = match (user_scope, action, locale) {
        (true, SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("停止用户服务 {unit_label}？"),
        (true, SystemdUnitAction::Disable, UiLocale::ZhCn) => format!("禁用用户服务自启 {unit_label}？"),
        (false, SystemdUnitAction::Start, UiLocale::ZhCn) => format!("启动系统服务 {unit_label}？"),
        (false, SystemdUnitAction::Restart, UiLocale::ZhCn) => format!("重启系统服务 {unit_label}？"),
        (false, SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("停止系统服务 {unit_label}？"),
        (false, SystemdUnitAction::Enable, UiLocale::ZhCn) => format!("开启系统服务自启 {unit_label}？"),
        (false, SystemdUnitAction::Disable, UiLocale::ZhCn) => format!("禁用系统服务自启 {unit_label}？"),
        (_, _, UiLocale::ZhCn) => format!("修改服务 {unit_label}？"),
        (true, SystemdUnitAction::Stop, UiLocale::EnUs) => format!("Stop User Service {unit_label}?"),
        (true, SystemdUnitAction::Disable, UiLocale::EnUs) => format!("Disable User Service {unit_label}?"),
        (false, SystemdUnitAction::Start, UiLocale::EnUs) => format!("Start System Service {unit_label}?"),
        (false, SystemdUnitAction::Restart, UiLocale::EnUs) => format!("Restart System Service {unit_label}?"),
        (false, SystemdUnitAction::Stop, UiLocale::EnUs) => format!("Stop System Service {unit_label}?"),
        (false, SystemdUnitAction::Enable, UiLocale::EnUs) => format!("Enable System Service {unit_label}?"),
        (false, SystemdUnitAction::Disable, UiLocale::EnUs) => format!("Disable System Service {unit_label}?"),
        (_, _, UiLocale::EnUs) => format!("Modify Service {unit_label}?"),
    };

    let body = if user_scope {
        tr(
            locale,
            "停止或禁用关键用户会话服务可能中断桌面、音频或输入法功能。",
            "Stopping or disabling core session services may interrupt active desktop, audio, or input features.",
        )
    } else {
        tr(
            locale,
            "系统级单元操作将通过 Polkit 请求管理员鉴权，请确认是否继续。",
            "Controlling a system-wide systemd unit requires administrator authentication via Polkit.",
        )
    };

    let accept = match (action, locale) {
        (SystemdUnitAction::Start, UiLocale::ZhCn) => "启动服务",
        (SystemdUnitAction::Restart, UiLocale::ZhCn) => "重启服务",
        (SystemdUnitAction::Stop, UiLocale::ZhCn) => "停止服务",
        (SystemdUnitAction::Enable, UiLocale::ZhCn) => "开启自启",
        (SystemdUnitAction::Disable, UiLocale::ZhCn) => "禁用自启",
        (SystemdUnitAction::Start, UiLocale::EnUs) => "Start Service",
        (SystemdUnitAction::Restart, UiLocale::EnUs) => "Restart Service",
        (SystemdUnitAction::Stop, UiLocale::EnUs) => "Stop Service",
        (SystemdUnitAction::Enable, UiLocale::EnUs) => "Enable Unit",
        (SystemdUnitAction::Disable, UiLocale::EnUs) => "Disable Unit",
    };

    (heading, body, accept)
}
