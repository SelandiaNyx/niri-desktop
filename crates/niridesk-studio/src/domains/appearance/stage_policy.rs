//! Domain 1 Sub-tab 2 (`"layout"`) — Phase 2 Stage Engine Residence Policy & GTK4 Renderer
//! Preference Card (`"appearance-stage-policy"`).
//!
//! - **Owns**:
//!   1. `StageUiResidencePolicy` 3-mode selector (`BalancedResident` default / `EcoOnDemand`
//!      30s idle deep reclaim / `UltraLowLatency` warm overlay retention), persisting to
//!      `appearance.json` and applying immediately via live daemon reload.
//!   2. `UiGtkRendererPreference` 3-mode selector (`VulkanFirst` default / `GlForced` / `Auto`),
//!      persisting to `appearance.json` and providing a safe user-level `systemctl --user restart
//!      niridesk-shell.service` action button when changed (zero `sudo`).
//! - **Does NOT own**: 4-way Spatial Rail edge/style controls (`shell_layout.rs`) or low-level
//!   EGL/GLES shader management (`niridesk-stage`).
//! - **Fault-isolation & single-language invariants**:
//!   - All user-facing copy passes `niridesk_design::validate_single_language_copy` for both
//!     `UiLocale::ZhCn` and `UiLocale::EnUs`.
//!   - In `read_only_mode`, disk writes and systemd restarts are skipped safely.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{StageUiResidencePolicy, UiGtkRendererPreference, tr};
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemdUnitAction, control_systemd_user_unit};

use super::AppearanceSyncHooks;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, make_pill_button, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

fn format_stage_policy_summary(cfg: &ActiveThemeConfig) -> String {
    match cfg.locale {
        UiLocale::ZhCn => format!(
            "面板常驻策略：{} · 渲染后端偏好：{}",
            cfg.stage_ui_residence.label(cfg.locale),
            cfg.ui_gtk_renderer.label(cfg.locale),
        ),
        UiLocale::EnUs => format!(
            "Residence Policy: {} · Renderer Preference: {}",
            cfg.stage_ui_residence.label(cfg.locale),
            cfg.ui_gtk_renderer.label(cfg.locale),
        ),
    }
}

/// Build Card `"appearance-stage-policy"` for `StageUiResidencePolicy` and `UiGtkRendererPreference`.
pub(super) fn build_stage_policy_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let init_cfg = runtime.theme_state.borrow().clone();
    let boot_renderer = init_cfg.ui_gtk_renderer;

    let (card, actions, body) = build_section_card(
        tr(loc, "渲染引擎与常驻内存策略", "Stage Engine & UI Residence Policy"),
        Some(tr(
            loc,
            "控制桌面面板在闲置时的内存与显存回收节奏，以及渲染后端优先级；切换渲染后端后可点击下方按钮重启桌面服务使其生效。",
            "Tune idle memory and GPU buffer reclamation for panel surfaces and choose the GTK4 renderer backend preference; restart the desktop shell after changing the renderer.",
        )),
    );

    let state_badge = gtk4::Label::new(Some(init_cfg.stage_ui_residence.label(loc)));
    state_badge.add_css_class("nd-badge");
    state_badge.add_css_class("nd-badge-ok");
    actions.append(&state_badge);

    // 1. Stage UI Residence Policy (`BalancedResident` / `EcoOnDemand` / `UltraLowLatency`)
    let residence_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    residence_pane.add_css_class("nd-subcard");

    let res_title = gtk4::Label::new(Some(tr(loc, "面板常驻与内存策略", "Panel Residence Policy")));
    res_title.add_css_class("nd-nav-title");
    res_title.set_halign(gtk4::Align::Start);
    residence_pane.append(&res_title);

    let res_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    res_row.set_hexpand(true);
    let res_buttons: Rc<RefCell<Vec<(StageUiResidencePolicy, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for policy in StageUiResidencePolicy::ALL {
        let btn = make_pill_button(policy.label(loc), init_cfg.stage_ui_residence == policy);
        btn.set_tooltip_text(Some(policy.description(loc)));
        res_row.append(&btn);
        res_buttons.borrow_mut().push((policy, btn));
    }
    residence_pane.append(&res_row);

    let res_desc = gtk4::Label::new(Some(init_cfg.stage_ui_residence.description(loc)));
    res_desc.add_css_class("nd-caption");
    res_desc.set_halign(gtk4::Align::Start);
    res_desc.set_xalign(0.0);
    res_desc.set_wrap(true);
    residence_pane.append(&res_desc);
    body.append(&residence_pane);

    // 2. GTK4 Renderer Preference (`VulkanFirst` / `GlForced` / `Auto`) + User-Service Restart Action
    let renderer_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    renderer_pane.add_css_class("nd-subcard");

    let ren_title = gtk4::Label::new(Some(tr(loc, "界面渲染后端优先级", "GTK4 Renderer Backend")));
    ren_title.add_css_class("nd-nav-title");
    ren_title.set_halign(gtk4::Align::Start);
    renderer_pane.append(&ren_title);

    let ren_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    ren_row.set_hexpand(true);
    let ren_buttons: Rc<RefCell<Vec<(UiGtkRendererPreference, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for pref in UiGtkRendererPreference::ALL {
        let btn = make_pill_button(pref.label(loc), init_cfg.ui_gtk_renderer == pref);
        btn.set_tooltip_text(Some(pref.description(loc)));
        ren_row.append(&btn);
        ren_buttons.borrow_mut().push((pref, btn));
    }

    let restart_btn = gtk4::Button::with_label(tr(
        loc,
        "重启桌面服务以应用",
        "Restart Shell to Apply",
    ));
    restart_btn.add_css_class("nd-pill");
    restart_btn.set_hexpand(false);
    restart_btn.set_visible(false);
    restart_btn.set_tooltip_text(Some(tr(
        loc,
        "重启当前用户级桌面会话服务使新的渲染后端生效（无需管理员权限）",
        "Restart the user-level desktop shell service to apply the new renderer backend (no root required)",
    )));
    set_pointer(&restart_btn);
    if runtime.read_only_mode {
        restart_btn.set_sensitive(false);
    }
    ren_row.append(&restart_btn);
    renderer_pane.append(&ren_row);

    let ren_desc = gtk4::Label::new(Some(init_cfg.ui_gtk_renderer.description(loc)));
    ren_desc.add_css_class("nd-caption");
    ren_desc.set_halign(gtk4::Align::Start);
    ren_desc.set_xalign(0.0);
    ren_desc.set_wrap(true);
    renderer_pane.append(&ren_desc);
    body.append(&renderer_pane);

    let status_lbl = gtk4::Label::new(Some(&format_stage_policy_summary(&init_cfg)));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    // Wire StageUiResidencePolicy pills (live apply!)
    for (policy, btn) in res_buttons.borrow().iter() {
        let target = *policy;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let res_btns_c = Rc::clone(&res_buttons);
        let res_desc_c = res_desc.clone();
        let badge_c = state_badge.clone();
        let st_c = status_lbl.clone();

        btn.connect_clicked(move |_| {
            let (cfg_snapshot, renderer) = {
                let mut g = rt.theme_state.borrow_mut();
                g.stage_ui_residence = target;
                (g.clone(), g.ui_gtk_renderer)
            };
            for (p, b) in res_btns_c.borrow().iter() {
                set_pill_active(b, *p == target);
            }
            res_desc_c.set_text(target.description(loc));
            set_badge_state(&badge_c, BadgeKind::Ok, target.label(loc));
            st_c.set_text(&format_stage_policy_summary(&cfg_snapshot));
            rt.persist_stage_policy_and_reload(target, renderer);
            coord_c.toast(tr(
                loc,
                "已更新桌面面板常驻内存策略并实时生效。",
                "Updated panel residence policy and applied live.",
            ));
        });
    }

    // Wire UiGtkRendererPreference pills (persists immediately; shows restart action button when changed)
    for (pref, btn) in ren_buttons.borrow().iter() {
        let target = *pref;
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let ren_btns_c = Rc::clone(&ren_buttons);
        let ren_desc_c = ren_desc.clone();
        let restart_c = restart_btn.clone();
        let st_c = status_lbl.clone();

        btn.connect_clicked(move |_| {
            let (cfg_snapshot, residence) = {
                let mut g = rt.theme_state.borrow_mut();
                g.ui_gtk_renderer = target;
                (g.clone(), g.stage_ui_residence)
            };
            for (p, b) in ren_btns_c.borrow().iter() {
                set_pill_active(b, *p == target);
            }
            ren_desc_c.set_text(target.description(loc));
            restart_c.set_visible(target != boot_renderer);
            st_c.set_text(&format_stage_policy_summary(&cfg_snapshot));
            rt.persist_stage_policy_and_reload(residence, target);
            coord_c.toast(tr(
                loc,
                "已保存渲染后端偏好，重启桌面服务后生效。",
                "Saved renderer preference; restart the desktop shell to apply.",
            ));
        });
    }

    // Wire safe user-level `systemctl --user restart niridesk-shell.service` button
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        restart_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            let st_done = st_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    control_systemd_user_unit("niridesk-shell.service", SystemdUnitAction::Restart)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(_) => {
                            btn_done.set_visible(false);
                            let msg = tr(
                                loc,
                                "已重启桌面会话服务并应用新的渲染后端。",
                                "Restarted desktop shell service with the selected renderer.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("重启桌面服务失败：{err}"),
                                UiLocale::EnUs => format!("Failed to restart desktop shell: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Keep synchronized when external theme/config reloads update `ActiveThemeConfig`.
    {
        let res_ref = Rc::clone(&res_buttons);
        let ren_ref = Rc::clone(&ren_buttons);
        let res_desc_w = res_desc;
        let ren_desc_w = ren_desc;
        let badge_w = state_badge;
        let st_w = status_lbl;
        hooks.register_theme_updater(move |cfg| {
            for (p, b) in res_ref.borrow().iter() {
                set_pill_active(b, *p == cfg.stage_ui_residence);
            }
            for (p, b) in ren_ref.borrow().iter() {
                set_pill_active(b, *p == cfg.ui_gtk_renderer);
            }
            res_desc_w.set_text(cfg.stage_ui_residence.description(cfg.locale));
            ren_desc_w.set_text(cfg.ui_gtk_renderer.description(cfg.locale));
            set_badge_state(&badge_w, BadgeKind::Ok, cfg.stage_ui_residence.label(cfg.locale));
            st_w.set_text(&format_stage_policy_summary(cfg));
        });
    }

    card
}

#[cfg(test)]
mod tests {
    use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};

    use super::*;

    #[test]
    fn stage_policy_card_copy_passes_strict_single_language_audit() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => DesignLocale::ZhCn,
                UiLocale::EnUs => DesignLocale::EnUs,
            };
            for copy in [
                tr(loc, "渲染引擎与常驻内存策略", "Stage Engine & UI Residence Policy"),
                tr(
                    loc,
                    "控制桌面面板在闲置时的内存与显存回收节奏，以及渲染后端优先级；切换渲染后端后可点击下方按钮重启桌面服务使其生效。",
                    "Tune idle memory and GPU buffer reclamation for panel surfaces and choose the GTK4 renderer backend preference; restart the desktop shell after changing the renderer.",
                ),
                tr(loc, "面板常驻与内存策略", "Panel Residence Policy"),
                tr(loc, "界面渲染后端优先级", "GTK4 Renderer Backend"),
                tr(loc, "重启桌面服务以应用", "Restart Shell to Apply"),
                tr(
                    loc,
                    "重启当前用户级桌面会话服务使新的渲染后端生效（无需管理员权限）",
                    "Restart the user-level desktop shell service to apply the new renderer backend (no root required)",
                ),
                tr(
                    loc,
                    "已更新桌面面板常驻内存策略并实时生效。",
                    "Updated panel residence policy and applied live.",
                ),
                tr(
                    loc,
                    "已保存渲染后端偏好，重启桌面服务后生效。",
                    "Saved renderer preference; restart the desktop shell to apply.",
                ),
                tr(
                    loc,
                    "已重启桌面会话服务并应用新的渲染后端。",
                    "Restarted desktop shell service with the selected renderer.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(d_loc, copy),
                    Ok(()),
                    "stage_policy copy violation ({loc:?}): {copy:?}"
                );
            }
        }
    }
}
