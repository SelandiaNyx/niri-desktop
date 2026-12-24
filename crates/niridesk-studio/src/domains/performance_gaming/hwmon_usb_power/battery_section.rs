//! Laptop battery charge threshold controls (`60%` / `80%` / `100%`) with graceful desktop
//! fallback for `"perf-usb-power"`.
//!
//! - **What this file owns**: `BatterySectionCtx` and `render_battery_charge_limit_section`.
//! - **Does NOT own**: USB peripheral rows (`usb_section.rs`), `logind` policy
//!   (`usb_power_card.rs`), or `hwmon` sensors (`hwmon_card.rs`).
//! - **Safety boundaries**: Desktop machines without batteries or unsupported firmware degrade
//!   cleanly; threshold mutations require `confirm_suggested` + Polkit authorization.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemOpsError, set_battery_charge_threshold_via_polkit};

use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

use super::helpers::{RefreshWeakSlot, UsbPowerSnapshot, format_polkit_err};

pub(super) struct BatterySectionCtx {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) content_box: gtk4::Box,
    pub(super) badge: gtk4::Label,
    pub(super) busy_bat: Rc<Cell<bool>>,
    pub(super) refresh_weak: RefreshWeakSlot,
    pub(super) loc: UiLocale,
}

pub(super) fn render_battery_charge_limit_section(
    ctx: &BatterySectionCtx,
    snap: &UsbPowerSnapshot,
) {
    let loc = ctx.loc;
    clear_box_children(&ctx.content_box);
    let pwr = &snap.power_hw;
    match pwr.battery_name.as_deref() {
        None => {
            set_badge_state(
                &ctx.badge,
                BadgeKind::Neutral,
                tr(loc, "无内建电池", "No Battery"),
            );
            let note = gtk4::Label::new(Some(tr(
                loc,
                "当前未检测到内建电池（台式机环境已自动跳过电池充电上限配置）。",
                "No built-in battery detected (battery charge limit skipped on desktop hardware).",
            )));
            note.add_css_class("nd-caption");
            note.set_halign(gtk4::Align::Start);
            note.set_xalign(0.0);
            note.set_wrap(true);
            ctx.content_box.append(&note);
        }
        Some(bat_name) => {
            let pct_txt = pwr
                .battery_percent
                .map_or_else(|| "—".to_string(), |p| format!("{p}%"));
            let bat_status_raw = pwr.battery_status.as_deref().unwrap_or("");
            let badge_txt = if let Some(limit) = pwr.charge_threshold_end {
                match loc {
                    UiLocale::ZhCn => format!("{bat_name} · {pct_txt} · 上限 {limit}%"),
                    UiLocale::EnUs => format!("{bat_name} · {pct_txt} · Limit {limit}%"),
                }
            } else {
                format!("{bat_name} · {pct_txt}")
            };
            ctx.badge.set_text(&badge_txt);
            ctx.badge.add_css_class("nd-user-content");

            if !pwr.charge_threshold_supported {
                let status_line = gtk4::Label::new(Some(tr(
                    loc,
                    "当前笔记本电池固件未提供充电上限调节接口。",
                    "Battery firmware does not expose charge stop threshold sysfs controls.",
                )));
                status_line.add_css_class("nd-caption");
                status_line.set_halign(gtk4::Align::Start);
                status_line.set_xalign(0.0);
                status_line.set_wrap(true);
                ctx.content_box.append(&status_line);
                return;
            }

            let info_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let name_badge = gtk4::Label::new(Some(bat_name));
            name_badge.add_css_class("nd-badge");
            name_badge.add_css_class("nd-user-content");
            info_row.append(&name_badge);

            if !bat_status_raw.is_empty() {
                let st_badge = gtk4::Label::new(Some(bat_status_raw));
                st_badge.add_css_class("nd-badge");
                st_badge.add_css_class("nd-user-content");
                info_row.append(&st_badge);
            }

            let persist_badge = gtk4::Label::new(None);
            if snap.battery_persisted_conf {
                set_badge_state(
                    &persist_badge,
                    BadgeKind::Ok,
                    tr(loc, "开机持久化已启用", "Boot Persistence Active"),
                );
            } else {
                set_badge_state(
                    &persist_badge,
                    BadgeKind::Neutral,
                    tr(loc, "应用时自动写入开机持久化规则", "Auto-Persists on Boot"),
                );
            }
            persist_badge.set_tooltip_text(Some(tr(
                loc,
                "每次应用充电上限均通过 98-niridesk-battery-threshold.conf 在开机时自动生效",
                "Threshold updates always install 98-niridesk-battery-threshold.conf for boot persistence",
            )));
            info_row.append(&persist_badge);
            ctx.content_box.append(&info_row);

            let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let cur_limit = pwr.charge_threshold_end;
            for (pct, zh_lbl, en_lbl) in [
                (60_u8, "60% 护电", "60% Preserve"),
                (80_u8, "80% 均衡", "80% Balanced"),
                (100_u8, "100% 充满", "100% Full"),
            ] {
                let btn = make_pill_button(tr(loc, zh_lbl, en_lbl), cur_limit == Some(pct));
                if ctx.runtime.read_only_mode {
                    btn.set_sensitive(false);
                    btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    let bat_owned = bat_name.to_string();
                    let rt_run = ctx.runtime.clone();
                    let coord_run = ctx.coord.clone();
                    let b_flag = Rc::clone(&ctx.busy_bat);
                    let slot_c = ctx.refresh_weak.clone();
                    btn.connect_clicked(move |clicked| {
                        if rt_run.read_only_mode || b_flag.get() {
                            return;
                        }
                        let heading = match loc {
                            UiLocale::ZhCn => format!("将 {bat_owned} 充电上限设为 {pct}%？"),
                            UiLocale::EnUs => format!("Set {bat_owned} charge limit to {pct}%?"),
                        };
                        let body = tr(
                            loc,
                            "将通过 Polkit 写入 sysfs 阈值及 98-niridesk-battery-threshold.conf 开机持久化规则，可随时改回 100%。",
                            "Writes the sysfs threshold and 98-niridesk-battery-threshold.conf via Polkit for boot persistence. Change back to 100% at any time.",
                        );
                        let bat_bg = bat_owned.clone();
                        let rt_exec = rt_run.clone();
                        let coord_exec = coord_run.clone();
                        let b_exec = Rc::clone(&b_flag);
                        let slot_exec = slot_c.clone();
                        super::super::confirm_suggested(
                            Some(clicked),
                            &heading,
                            body,
                            tr(loc, "授权并应用", "Authorize & Apply"),
                            loc,
                            move || {
                                if b_exec.replace(true) {
                                    return;
                                }
                                let coord_fin = coord_exec.clone();
                                let b_fin = Rc::clone(&b_exec);
                                let slot_fin = slot_exec;
                                coord_exec.spawn_scoped(
                                    &rt_exec,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            set_battery_charge_threshold_via_polkit(&bat_bg, pct)
                                        })
                                        .await
                                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                                    },
                                    move |res| {
                                        b_fin.set(false);
                                        match res {
                                            Ok(()) => {
                                                let msg = match loc {
                                                    UiLocale::ZhCn => format!(
                                                        "已设置电池充电上限为 {pct}% 并写入开机持久化配置。"
                                                    ),
                                                    UiLocale::EnUs => format!(
                                                        "Set battery charge limit to {pct}% and persisted across boots."
                                                    ),
                                                };
                                                coord_fin.toast(&msg);
                                            }
                                            Err(ref err) => {
                                                let msg = format_polkit_err(
                                                    err,
                                                    "已取消 Polkit 授权，电池充电上限未变更。",
                                                    "Polkit authentication cancelled; charge limit unchanged.",
                                                    "设置电池充电上限失败",
                                                    "Failed setting battery charge limit",
                                                    loc,
                                                );
                                                coord_fin.toast(&msg);
                                            }
                                        }
                                        if let Some(rc) = slot_fin.upgrade()
                                            && let Some(ref f) = *rc.borrow()
                                        {
                                            f();
                                        }
                                    },
                                );
                            },
                            || {},
                        );
                    });
                }
                ctrl_row.append(&btn);
            }
            ctx.content_box.append(&ctrl_row);
        }
    }
}
