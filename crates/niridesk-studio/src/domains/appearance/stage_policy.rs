//! Stage residence and preferred renderer within the existing appearance card.
//! Save through the window's checked document. Changing the renderer does
//! not authorize a service restart. A separate review opens the user service
//! list, which owns identity checks, action confirmation and result handling.

use gtk4::prelude::*;
use niridesk_design::{StageUiResidencePolicy, UiGtkRendererPreference, tr};
use niridesk_ipc::UiLocale;
use std::rc::Rc;

use super::AppearanceSyncHooks;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card, build_segmented,
    confirm_action, set_badge_state, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, AppearanceStatus, StudioRuntime};

fn policy_help(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "面板常驻策略可即时更新。渲染偏好在下次启动桌面时生效，实际后端取决于驱动支持。",
        "Panel residence can update now. The renderer preference takes effect on the next desktop launch, subject to driver support.",
    )
}

fn review_help(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "将打开当前用户的桌面服务检查页。重启可能中断其他本地会话，并丢失正在审阅的更改。建议等待下次启动。查看服务不会重启桌面。",
        "Open the desktop service for this account. Restarting may interrupt other local sessions and discard changes under review. Waiting until the next launch is recommended. Viewing the service does not restart the desktop.",
    )
}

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

    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "渲染引擎与常驻内存策略",
            "Stage Engine & UI Residence Policy",
        ),
        Some(policy_help(loc)),
    );

    let review = gtk4::Button::with_label(tr(loc, "查看桌面服务", "View Desktop Service"));
    review.add_css_class("nd-action-secondary");
    review.set_tooltip_text(Some(review_help(loc)));
    set_pointer(&review);
    actions.append(&review);

    let state_badge = gtk4::Label::new(Some(init_cfg.stage_ui_residence.label(loc)));
    state_badge.add_css_class("nd-badge");
    state_badge.add_css_class("nd-badge-ok");
    actions.append(&state_badge);

    let status_lbl = gtk4::Label::new(Some(&format_stage_policy_summary(&init_cfg)));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);

    // Unified hairline-grouped list for Residence Policy & GTK4 Renderer Backend
    let policy_list = build_list();

    // 1. Stage UI Residence Policy (`BalancedResident` / `EcoOnDemand` / `UltraLowLatency`)
    let res_lr = build_list_row(
        None,
        tr(loc, "面板常驻与内存策略", "Panel Residence Policy"),
        Some(init_cfg.stage_ui_residence.description(loc)),
        false,
    );
    let res_desc = res_lr
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));
    res_desc.set_wrap(true);

    let res_opts: Vec<(StageUiResidencePolicy, &str, Option<&str>)> = StageUiResidencePolicy::ALL
        .iter()
        .map(|&p| (p, p.label(loc), Some(p.description(loc))))
        .collect();
    let res_seg = {
        let rt = runtime.clone();
        let res_desc_c = res_desc.clone();
        let badge_c = state_badge.clone();
        let st_c = status_lbl.clone();
        build_segmented(&res_opts, init_cfg.stage_ui_residence, move |target| {
            let (cfg_snapshot, renderer) = {
                let mut g = rt.theme_state.borrow_mut();
                g.stage_ui_residence = target;
                (g.clone(), g.ui_gtk_renderer)
            };
            res_desc_c.set_text(target.description(loc));
            set_badge_state(&badge_c, BadgeKind::Ok, target.label(loc));
            st_c.set_text(&format_stage_policy_summary(&cfg_snapshot));
            rt.persist_stage_policy_and_reload(target, renderer);
        })
    };
    res_lr.trailing.append(&res_seg.container);
    policy_list.append(&res_lr.root);

    // 2. GTK4 Renderer Preference (`VulkanFirst` / `GlForced` / `Auto`)
    let ren_lr = build_list_row(
        None,
        tr(loc, "界面渲染后端优先级", "GTK4 Renderer Backend"),
        Some(init_cfg.ui_gtk_renderer.description(loc)),
        false,
    );
    let ren_desc = ren_lr
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));
    ren_desc.set_wrap(true);

    let ren_opts: Vec<(UiGtkRendererPreference, &str, Option<&str>)> = UiGtkRendererPreference::ALL
        .iter()
        .map(|&p| (p, p.label(loc), Some(p.description(loc))))
        .collect();
    let ren_seg = {
        let rt = runtime.clone();
        let ren_desc_c = ren_desc.clone();
        let st_c = status_lbl.clone();
        build_segmented(&ren_opts, init_cfg.ui_gtk_renderer, move |target| {
            let (cfg_snapshot, residence) = {
                let mut g = rt.theme_state.borrow_mut();
                g.ui_gtk_renderer = target;
                (g.clone(), g.stage_ui_residence)
            };
            ren_desc_c.set_text(target.description(loc));
            st_c.set_text(&format_stage_policy_summary(&cfg_snapshot));
            rt.persist_stage_policy_and_reload(residence, target);
        })
    };
    ren_lr.trailing.append(&ren_seg.container);
    policy_list.append(&ren_lr.root);

    body.append(&policy_list);
    body.append(&status_lbl);

    let receipt = gtk4::Label::builder()
        .xalign(0.)
        .hexpand(true)
        .wrap(true)
        .width_chars(1)
        .build();
    receipt.add_css_class("nd-caption");
    body.append(&receipt);
    let callback: Rc<dyn Fn(AppearanceStatus, bool)> = {
        let message = receipt.downgrade();
        let button = review.downgrade();
        let preview = runtime.read_only_mode;
        Rc::new(move |status, _| {
            if let Some(label) = message.upgrade() {
                label.set_visible(!preview && status != AppearanceStatus::Ready);
                label.set_text(status.message(loc));
            }
            if let Some(btn) = button.upgrade() {
                btn.set_sensitive(!preview && !status.busy());
            }
        })
    };
    runtime.appearance.on_status(&callback);
    receipt.connect_destroy(move |_| {
        let _lease = &callback;
    });

    let rt = runtime.clone();
    let coord = coord.clone();
    review.connect_clicked(move |btn| {
        if rt.read_only_mode {
            return;
        }
        if rt.appearance.reviewed().is_none() {
            coord.toast(tr(
                loc,
                "请先在主题预设中刷新并核对外观设置。",
                "Refresh the appearance settings in Presets first.",
            ));
            return;
        }
        let generation = coord.generation();
        let next = rt.clone();
        let done = coord.clone();
        confirm_action(
            Some(btn),
            tr(
                loc,
                "查看当前用户的桌面服务？",
                "View this account’s desktop service?",
            ),
            review_help(loc),
            tr(loc, "查看服务", "View Service"),
            move || {
                if done.generation() == generation {
                    next.appearance.request_service_review(&done);
                }
            },
        );
    });

    // Keep synchronized when external theme/config reloads update `ActiveThemeConfig`.
    {
        let res_seg_w = res_seg;
        let ren_seg_w = ren_seg;
        let res_desc_w = res_desc;
        let ren_desc_w = ren_desc;
        let badge_w = state_badge;
        let st_w = status_lbl;
        hooks.register_theme_updater(move |cfg| {
            res_seg_w.set_active(cfg.stage_ui_residence);
            ren_seg_w.set_active(cfg.ui_gtk_renderer);
            res_desc_w.set_text(cfg.stage_ui_residence.description(cfg.locale));
            ren_desc_w.set_text(cfg.ui_gtk_renderer.description(cfg.locale));
            set_badge_state(
                &badge_w,
                BadgeKind::Ok,
                cfg.stage_ui_residence.label(cfg.locale),
            );
            st_w.set_text(&format_stage_policy_summary(cfg));
        });
    }

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage_policy_card_copy_passes_strict_single_language_audit() {
        for loc in UiLocale::ALL {
            for text in [
                policy_help(loc),
                review_help(loc),
                tr(loc, "查看桌面服务", "View Desktop Service"),
            ] {
                assert_eq!(
                    niridesk_design::validate_single_language_copy(loc, text),
                    Ok(())
                );
            }
        }
    }

    #[test]
    fn review_explicitly_describes_timing_and_risk_to_other_sessions() {
        assert!(policy_help(UiLocale::ZhCn).contains("下次启动"));
        assert!(policy_help(UiLocale::EnUs).contains("next desktop launch"));
        assert!(review_help(UiLocale::ZhCn).contains("其他本地会话"));
        assert!(review_help(UiLocale::EnUs).contains("other local sessions"));
    }
}
