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

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{StageUiResidencePolicy, UiGtkRendererPreference, tr};
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemdUnitAction, control_systemd_user_unit};

use super::AppearanceSyncHooks;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card, build_segmented,
    set_badge_state, set_pointer,
};
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

/// Maximum scalar count (including trailing `'…'`) for sanitized restart error strings.
const MAX_STATUS_ERROR_CHARS: usize = 240;

/// Returns `true` for the canonical 17 Unicode Bidi/zero-width format characters that can
/// reorder or conceal glyphs inside single-line GTK labels and toasts.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted error text for single-line GTK status labels:
/// collapse whitespace first (so `\r`/`\n`/`\t` never fuse adjacent tokens), then drop remaining
/// control chars and canonical 17-char Bidi/zero-width markers, capping length with `'…'`.
fn sanitize_status_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace (including \r, \n, \t, NBSP, etc.) BEFORE is_control() so
        // line breaks and tabs separate tokens cleanly instead of concatenating them.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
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
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

fn format_restart_failed_msg(err: &str, loc: UiLocale) -> String {
    let safe_err = sanitize_status_text(err, MAX_STATUS_ERROR_CHARS);
    match (loc, safe_err.is_empty()) {
        (UiLocale::ZhCn, true) => "重启桌面服务失败：未知错误".to_string(),
        (UiLocale::ZhCn, false) => format!("重启桌面服务失败：{safe_err}"),
        (UiLocale::EnUs, true) => "Failed to restart desktop shell: unknown error".to_string(),
        (UiLocale::EnUs, false) => format!("Failed to restart desktop shell: {safe_err}"),
    }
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
    let boot_renderer = Rc::new(Cell::new(init_cfg.ui_gtk_renderer));

    let (card, actions, body) = build_section_card(
        tr(loc, "渲染引擎与常驻内存策略", "Stage Engine & UI Residence Policy"),
        Some(tr(
            loc,
            "控制桌面面板在闲置时的内存与显存回收节奏，以及渲染后端优先级；切换渲染后端后可点击下方按钮重启桌面服务使其生效。",
            "Tune idle memory and GPU buffer reclamation for panel surfaces and choose the GTK4 renderer backend preference; restart the desktop shell after changing the renderer.",
        )),
    );

    let restart_btn = gtk4::Button::with_label(tr(
        loc,
        "重启桌面服务以应用",
        "Restart Shell to Apply",
    ));
    restart_btn.add_css_class("nd-action-primary");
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
    actions.append(&restart_btn);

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
        let coord_c = coord.clone();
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
            coord_c.toast(tr(
                loc,
                "已更新桌面面板常驻内存策略并实时生效。",
                "Updated panel residence policy and applied live.",
            ));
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
        let coord_c = coord.clone();
        let ren_desc_c = ren_desc.clone();
        let restart_w = restart_btn.downgrade();
        let st_c = status_lbl.clone();
        let boot_r = Rc::clone(&boot_renderer);
        build_segmented(&ren_opts, init_cfg.ui_gtk_renderer, move |target| {
            let (cfg_snapshot, residence) = {
                let mut g = rt.theme_state.borrow_mut();
                g.ui_gtk_renderer = target;
                (g.clone(), g.stage_ui_residence)
            };
            ren_desc_c.set_text(target.description(loc));
            if let Some(restart_btn) = restart_w.upgrade() {
                restart_btn.set_visible(target != boot_r.get());
            }
            st_c.set_text(&format_stage_policy_summary(&cfg_snapshot));
            rt.persist_stage_policy_and_reload(residence, target);
            coord_c.toast(tr(
                loc,
                "已保存渲染后端偏好，重启桌面服务后生效。",
                "Saved renderer preference; restart the desktop shell to apply.",
            ));
        })
    };
    ren_lr.trailing.append(&ren_seg.container);
    policy_list.append(&ren_lr.root);

    body.append(&policy_list);
    body.append(&status_lbl);

    // Wire safe user-level `systemctl --user restart niridesk-shell.service` button
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let boot_done = Rc::clone(&boot_renderer);
        let rt_done = rt.clone();
        restart_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.downgrade();
            let coord_done = coord_c.clone();
            let st_done = st_c.clone();
            let boot_inner = Rc::clone(&boot_done);
            let theme_inner = Rc::clone(&rt_done.theme_state);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    control_systemd_user_unit("niridesk-shell.service", SystemdUnitAction::Restart)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    let btn_opt = btn_done.upgrade();
                    if let Some(ref btn) = btn_opt {
                        btn.set_sensitive(true);
                    }
                    match res {
                        Ok(_) => {
                            boot_inner.set(theme_inner.borrow().ui_gtk_renderer);
                            if let Some(ref btn) = btn_opt {
                                btn.set_visible(false);
                            }
                            let msg = tr(
                                loc,
                                "已重启桌面会话服务并应用新的渲染后端。",
                                "Restarted desktop shell service with the selected renderer.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            let msg = format_restart_failed_msg(&err, loc);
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

    #[test]
    fn restart_error_formatter_strips_17_bidi_controls_and_collapses_whitespace_first() {
        let bidi_all_17 = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
        let hostile = format!("  unit{bidi_all_17}\r\n\t\u{00A0}\u{3000}failed\x07\x1b!  ");
        assert_eq!(sanitize_status_text(&hostile, 64), "unit failed!");
        assert_eq!(sanitize_status_text("abcdef", 0), "");
        assert_eq!(sanitize_status_text("abcdef", 1), "…");
        assert_eq!(sanitize_status_text("ab cdef", 4), "ab…");
        assert_eq!(
            format_restart_failed_msg(&hostile, UiLocale::EnUs),
            "Failed to restart desktop shell: unit failed!"
        );
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => DesignLocale::ZhCn,
                UiLocale::EnUs => DesignLocale::EnUs,
            };
            let empty = format_restart_failed_msg(&format!("\r\n{bidi_all_17}\x00\x7f"), loc);
            assert_eq!(validate_single_language_copy(d_loc, &empty), Ok(()));
        }
    }
}
