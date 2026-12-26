//! Governor and EPP pill builders using weak `FlowBox` captures to eliminate N-way GTK cycles.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuSiliconStatus, SystemOpsError, set_cpu_epp_via_polkit, set_cpu_governor_via_polkit,
};

use crate::domains::performance_gaming::silicon_scx::formatters::{
    effective_epp_for_ui, format_polkit_outcome_err, localized_epp_label,
    localized_governor_label_for, sanitize_sysfs_display_token,
};
use crate::domains::performance_gaming::silicon_scx::scx_card_widgets::RefreshSlotWeak;
use crate::domains::{DomainCoordinator, make_pill_button};
use crate::runtime::StudioRuntime;

// Single internal call site (`snapshot_sync::mod`); passes 8 distinct widget/cpu/runtime/slot handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_governor_pills(
    rt_c: &StudioRuntime,
    coord_c: &DomainCoordinator,
    g_row: &gtk4::Box,
    g_flow: &gtk4::FlowBox,
    cpu: &CpuSiliconStatus,
    busy_cp: &Rc<Cell<bool>>,
    ref_slot_w: &RefreshSlotWeak,
    loc: UiLocale,
) {
    while let Some(child) = g_flow.first_child() {
        g_flow.remove(&child);
    }
    let has_epp = !cpu.available_epps.is_empty();
    if cpu.available_governors.is_empty() {
        g_row.set_visible(false);
        return;
    }
    g_row.set_visible(true);
    for gov in &cpu.available_governors {
        let is_active = gov == &cpu.governor;
        let btn = match localized_governor_label_for(gov, has_epp, loc) {
            Some(lbl) => make_pill_button(lbl, is_active),
            None => {
                let clean = sanitize_sysfs_display_token(gov);
                let b = make_pill_button(if clean.is_empty() { "—" } else { &clean }, is_active);
                if !clean.is_empty() {
                    b.add_css_class("nd-user-content");
                }
                b
            }
        };
        if rt_c.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if busy_cp.get() {
            btn.set_sensitive(false);
        } else {
            let gov_owned = gov.clone();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let busy_flag = Rc::clone(busy_cp);
            let slot_w = ref_slot_w.clone();
            let g_flow_w = g_flow.downgrade();
            btn.connect_clicked(move |clicked| {
                if rt_run.read_only_mode || busy_flag.get() {
                    return;
                }
                if is_active {
                    coord_run.toast(tr(
                        loc,
                        "当前已处于该调频策略。",
                        "Already using this governor.",
                    ));
                    return;
                }
                let disp_clean = sanitize_sysfs_display_token(&gov_owned);
                let disp_fallback = if disp_clean.is_empty() {
                    "—"
                } else {
                    disp_clean.as_str()
                };
                let disp_lbl = localized_governor_label_for(&gov_owned, has_epp, loc)
                    .unwrap_or(disp_fallback);
                let body = match loc {
                    UiLocale::ZhCn => format!(
                        "将通过 Polkit 管理员授权把 CPU 调频策略切换为“{disp_lbl}”。是否继续？"
                    ),
                    UiLocale::EnUs => format!(
                        "Requests Polkit authorization to switch CPU scaling governor to \"{disp_lbl}\". Continue?"
                    ),
                };
                let gov_bg = gov_owned.clone();
                let gov_msg = gov_owned.clone();
                let rt_inner = rt_run.clone();
                let coord_fin = coord_run.clone();
                let busy_fin = Rc::clone(&busy_flag);
                let slot_fin = slot_w.clone();
                let g_lock_w = g_flow_w.clone();
                crate::domains::performance_gaming::confirm_suggested(
                    Some(clicked),
                    tr(loc, "切换 CPU 调频策略？", "Switch CPU Governor?"),
                    &body,
                    tr(loc, "授权切换", "Authorize & Switch"),
                    loc,
                    move || {
                        busy_fin.set(true);
                        if let Some(g_lock) = g_lock_w.upgrade() {
                            let mut child = g_lock.first_child();
                            while let Some(c) = child {
                                c.set_sensitive(false);
                                child = c.next_sibling();
                            }
                        }
                        let busy_done = Rc::clone(&busy_fin);
                        let coord_done = coord_fin.clone();
                        let slot_done = slot_fin.clone();
                        coord_fin.spawn_scoped(
                            &rt_inner,
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    set_cpu_governor_via_polkit(&gov_bg)
                                })
                                .await
                                .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                            },
                            move |res| {
                                busy_done.set(false);
                                match res {
                                    Ok(()) => {
                                        let disp_c = sanitize_sysfs_display_token(&gov_msg);
                                        let disp_fb = if disp_c.is_empty() {
                                            "—"
                                        } else {
                                            disp_c.as_str()
                                        };
                                        let disp = localized_governor_label_for(
                                            &gov_msg, has_epp, loc,
                                        )
                                        .unwrap_or(disp_fb);
                                        let msg = match loc {
                                            UiLocale::ZhCn => {
                                                format!("已应用 CPU 调频策略：{disp}")
                                            }
                                            UiLocale::EnUs => {
                                                format!("Applied CPU governor: {disp}")
                                            }
                                        };
                                        coord_done.toast(&msg);
                                    }
                                    Err(ref err) => {
                                        let msg = format_polkit_outcome_err(
                                            err,
                                            "已取消 Polkit 授权，调频策略未变更。",
                                            "Polkit authentication cancelled; governor unchanged.",
                                            "设置 CPU 调频策略失败",
                                            "Failed setting CPU governor",
                                            loc,
                                        );
                                        coord_done.toast(&msg);
                                    }
                                }
                                if let Some(slot) = slot_done.upgrade()
                                    && let Some(ref f) = *slot.borrow()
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
        g_flow.insert(&btn, -1);
        if let Some(child) = g_flow.last_child() {
            child.set_focusable(false);
        }
    }
}

// Single internal call site (`snapshot_sync::mod`); passes 9 distinct widget/cpu/runtime/slot handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_epp_pills(
    rt_c: &StudioRuntime,
    coord_c: &DomainCoordinator,
    e_row: &gtk4::Box,
    e_flow: &gtk4::FlowBox,
    e_hint: &gtk4::Box,
    cpu: &CpuSiliconStatus,
    busy_cp: &Rc<Cell<bool>>,
    ref_slot_w: &RefreshSlotWeak,
    loc: UiLocale,
) {
    while let Some(child) = e_flow.first_child() {
        e_flow.remove(&child);
    }
    let has_epp = !cpu.available_epps.is_empty();
    let effective_epp = effective_epp_for_ui(cpu).map(ToString::to_string);
    let epp_locked_perf = cpu.epp_locked_by_performance_governor;
    e_hint.set_visible(epp_locked_perf && has_epp);
    if cpu.available_epps.is_empty() {
        e_row.set_visible(false);
        return;
    }
    e_row.set_visible(true);
    for epp in &cpu.available_epps {
        let is_active = effective_epp.as_deref() == Some(epp.as_str());
        let will_switch_gov = epp_locked_perf && epp != "performance";
        let btn = match localized_epp_label(epp, loc) {
            Some(lbl) => make_pill_button(lbl, is_active),
            None => {
                let clean = sanitize_sysfs_display_token(epp);
                let b = make_pill_button(if clean.is_empty() { "—" } else { &clean }, is_active);
                if !clean.is_empty() {
                    b.add_css_class("nd-user-content");
                }
                b
            }
        };
        if rt_c.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if busy_cp.get() {
            btn.set_sensitive(false);
        } else {
            let epp_owned = epp.clone();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let busy_flag = Rc::clone(busy_cp);
            let slot_w = ref_slot_w.clone();
            let e_flow_w = e_flow.downgrade();
            btn.connect_clicked(move |clicked| {
                if rt_run.read_only_mode || busy_flag.get() {
                    return;
                }
                if is_active {
                    coord_run.toast(tr(
                        loc,
                        "当前已处于该 EPP 档位。",
                        "Already using this EPP policy.",
                    ));
                    return;
                }
                let disp_clean = sanitize_sysfs_display_token(&epp_owned);
                let disp_fallback = if disp_clean.is_empty() {
                    "—"
                } else {
                    disp_clean.as_str()
                };
                let disp_lbl = localized_epp_label(&epp_owned, loc).unwrap_or(disp_fallback);
                let body = match loc {
                    UiLocale::ZhCn => format!(
                        "将通过 Polkit 管理员授权把 CPU EPP 能效偏好切换为“{disp_lbl}”。是否继续？"
                    ),
                    UiLocale::EnUs => format!(
                        "Requests Polkit authorization to switch CPU EPP policy to \"{disp_lbl}\". Continue?"
                    ),
                };
                let epp_bg = epp_owned.clone();
                let epp_msg = epp_owned.clone();
                let rt_inner = rt_run.clone();
                let coord_fin = coord_run.clone();
                let busy_fin = Rc::clone(&busy_flag);
                let slot_fin = slot_w.clone();
                let e_lock_w = e_flow_w.clone();
                crate::domains::performance_gaming::confirm_suggested(
                    Some(clicked),
                    tr(loc, "切换 CPU EPP 能效策略？", "Switch CPU EPP Policy?"),
                    &body,
                    tr(loc, "授权切换", "Authorize & Switch"),
                    loc,
                    move || {
                        busy_fin.set(true);
                        if let Some(e_lock) = e_lock_w.upgrade() {
                            let mut child = e_lock.first_child();
                            while let Some(c) = child {
                                c.set_sensitive(false);
                                child = c.next_sibling();
                            }
                        }
                        let busy_done = Rc::clone(&busy_fin);
                        let coord_done = coord_fin.clone();
                        let slot_done = slot_fin.clone();
                        coord_fin.spawn_scoped(
                            &rt_inner,
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    set_cpu_epp_via_polkit(&epp_bg)
                                })
                                .await
                                .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                            },
                            move |res| {
                                busy_done.set(false);
                                match res {
                                    Ok(()) => {
                                        let disp_c = sanitize_sysfs_display_token(&epp_msg);
                                        let disp_fb = if disp_c.is_empty() {
                                            "—"
                                        } else {
                                            disp_c.as_str()
                                        };
                                        let disp = localized_epp_label(&epp_msg, loc)
                                            .unwrap_or(disp_fb);
                                        let msg = match (loc, will_switch_gov) {
                                            (UiLocale::ZhCn, true) => {
                                                format!("已切换 EPP 能效偏好：{disp}（已自动切换为动态调频）")
                                            }
                                            (UiLocale::ZhCn, false) => {
                                                format!("已切换 EPP 能效偏好：{disp}")
                                            }
                                            (UiLocale::EnUs, true) => {
                                                format!("Applied CPU EPP: {disp} (switched to dynamic scaling)")
                                            }
                                            (UiLocale::EnUs, false) => {
                                                format!("Applied CPU EPP: {disp}")
                                            }
                                        };
                                        coord_done.toast(&msg);
                                    }
                                    Err(ref err) => {
                                        let msg = format_polkit_outcome_err(
                                            err,
                                            "已取消 Polkit 授权，EPP 能效偏好未变更。",
                                            "Polkit authentication cancelled; EPP unchanged.",
                                            "设置 EPP 能效偏好失败",
                                            "Failed setting CPU EPP",
                                            loc,
                                        );
                                        coord_done.toast(&msg);
                                    }
                                }
                                if let Some(slot) = slot_done.upgrade()
                                    && let Some(ref f) = *slot.borrow()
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
        e_flow.insert(&btn, -1);
        if let Some(child) = e_flow.last_child() {
            child.set_focusable(false);
        }
    }
}
