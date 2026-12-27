//! Lower-center identity/session selectors, CapsLock/PAM banners, password capsule, feedback
//! badge, footer hint pill, power action pills, and top-level `paint_greeter_frame` compositor
//! for `niridesk-greeter::renderer::frame`.
//!
//! - **Owns**: Lower-center interactive control layout, footer action pills, and orchestrating
//!   the full greeter frame render pass into a [`GreeterHitMap`].
//! - **Does NOT own**: Backdrop blit / hero clock (`header_and_clock.rs`), SHM/PNG output sinks
//!   (`output.rs`), or individual widget drawing internals (`chrome_widgets/`, `capsule_icons/`).
//! - **Safety & degradation boundary**: Zero `unsafe`, zero GTK/Adw dependencies. Frame scale,
//!   font scales, and error shake offsets are sanitized before geometry calculation so non-finite
//!   inputs cannot poison the Cairo `Context` or produce `NaN` hit-test rectangles.

use cairo::Context;
use niridesk_backdrop::{
    hero_font_scale, optical_scale as greeter_optical_scale, theme_font_scale,
};
use niridesk_design::tr;
use niridesk_lock::renderer::RenderError;
use pango::Weight;

use super::super::capsule_icons::draw_password_capsule;
use super::super::chrome_widgets::{
    draw_footer_hint_pill, draw_frosted_status_badge, draw_power_action_pill, draw_selector_pill,
    sanitize_display_text,
};
use super::super::types_copy::{
    GreeterAuthVisualState, GreeterBackdropCache, GreeterFocus, GreeterFrameParams,
    GreeterHitMap, HitRect, HoveredTarget, capslock_badge_label, error_feedback_message,
    footer_hint_label, power_confirm_banner_label, poweroff_button_label, reboot_button_label,
};
use super::guards::{finite_or, safe_font_scale, safe_frame_scale, safe_shake_offset_px};
use super::header_and_clock::{
    FontStacks, FrameGeometry, paint_backdrop_and_chrome, paint_hero_clock_block,
};
use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::session::SessionKind;

const MAX_PAM_BANNER_CHARS: usize = 256;

/// Paint a complete 4K frosted-glass greeter frame onto `cr` using pre-built `backdrop`,
/// returning exact physical-pixel hit regions for pointer interaction.
pub fn paint_greeter_frame(
    cr: &Context,
    backdrop: &GreeterBackdropCache,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
    let (pw, ph) = backdrop.dimensions();
    if pw <= 0 || ph <= 0 {
        return Err(RenderError::InvalidDimensions {
            width: pw,
            height: ph,
        });
    }
    let w = f64::from(pw);
    let h = f64::from(ph);
    let s = safe_frame_scale(params.scale_factor);
    let theme = params.theme;
    let locale = params.locale;
    let center_x = (w * 0.5).round();
    let stacks = FontStacks::from_theme_locale(theme, locale);

    let geom = FrameGeometry {
        w,
        h,
        s,
        vs: finite_or(greeter_optical_scale(h, s), s),
        fs: safe_font_scale(theme_font_scale(theme)),
        fs_hero: safe_font_scale(hero_font_scale(theme)),
        center_x,
    };

    paint_backdrop_and_chrome(cr, backdrop, params, &stacks, geom)?;
    let rule_y = paint_hero_clock_block(cr, params, &stacks, geom)?;

    let (user_pill, session_pill, input_capsule, submit_button) =
        paint_selector_and_capsule(cr, params, &stacks, geom, rule_y)?;
    let (reboot_pill, poweroff_pill) = paint_footer_and_power(cr, params, &stacks, geom)?;

    Ok(GreeterHitMap {
        user_pill,
        session_pill,
        input_capsule,
        submit_button,
        reboot_pill,
        poweroff_pill,
    })
}

fn paint_selector_and_capsule(
    cr: &Context,
    params: &GreeterFrameParams<'_>,
    stacks: &FontStacks,
    geom: FrameGeometry,
    rule_y: f64,
) -> Result<(HitRect, HitRect, HitRect, HitRect), RenderError> {
    let FrameGeometry {
        w, h, s, fs, center_x, ..
    } = geom;
    let theme = params.theme;
    let locale = params.locale;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    // 3. Lower-Center Identity / Session Selector Row + Input Capsule.
    let capsule_w = (456.0 * s).round().min((w - (64.0 * s).round()).max(0.0));
    let capsule_h = (58.0 * s * fs.clamp(0.95, 1.18)).round();
    let shake_dx = match params.auth_state {
        GreeterAuthVisualState::Error {
            shake_offset_px, ..
        } => safe_shake_offset_px(shake_offset_px, s),
        _ => 0.0,
    };
    let capsule_y = (h * 0.675).round();
    let capsule_x = (center_x - capsule_w * 0.5 + shake_dx).round();
    let capsule_rect = HitRect {
        x: capsule_x,
        y: capsule_y,
        w: capsule_w,
        h: capsule_h,
    };

    // Place selector row cleanly above the banner/capsule zone.
    let selector_gap = (12.0 * s).round();
    let selector_h = (42.0 * s * fs.clamp(0.95, 1.18)).round();
    let half_w = ((capsule_w - selector_gap) * 0.5).floor().max(0.0);
    let base_selector_y =
        (capsule_y - selector_h - (54.0 * s).round()).max(rule_y + (16.0 * s).round());
    let selector_left = (center_x - capsule_w * 0.5).round();

    let user_rect = HitRect {
        x: selector_left,
        y: base_selector_y,
        w: half_w,
        h: selector_h,
    };
    let session_rect = HitRect {
        x: selector_left + half_w + selector_gap,
        y: base_selector_y,
        w: (capsule_w - half_w - selector_gap).max(0.0),
        h: selector_h,
    };

    let user_label = if params.focus == GreeterFocus::Username {
        params.username.to_string()
    } else if params.username.trim().is_empty() {
        tr(locale, "输入用户名", "Enter Username").to_string()
    } else {
        format!("@{}", params.username)
    };
    let user_keycap = if params.multiple_users {
        Some("F3")
    } else {
        Some("Tab")
    };
    draw_selector_pill(
        cr,
        user_rect,
        s,
        theme,
        &stacks.sans,
        &stacks.mono,
        &user_label,
        user_keycap,
        params.focus == GreeterFocus::Username,
        params.hovered == Some(HoveredTarget::UserPill),
        true,
    )?;

    let session_display = match params.session_kind {
        SessionKind::X11 => format!("{} (X11)", params.session_name),
        SessionKind::Wayland | SessionKind::Custom => params.session_name.to_string(),
    };
    let session_keycap = Some("F2");
    let _ = params.multiple_sessions;
    draw_selector_pill(
        cr,
        session_rect,
        s,
        theme,
        &stacks.sans,
        &stacks.mono,
        &session_display,
        session_keycap,
        false,
        params.hovered == Some(HoveredTarget::SessionPill),
        false,
    )?;

    // Optional banner directly above the input capsule (PAM challenge/info/error or CapsLock).
    let mut banner_bottom = capsule_y - (10.0 * s).round();
    if params.caps_lock_active {
        let est_h = (30.0 * s * fs.clamp(0.95, 1.18)).round();
        let bh = draw_frosted_status_badge(
            cr,
            center_x,
            banner_bottom - est_h,
            s,
            theme,
            &stacks.sans,
            capslock_badge_label(locale),
            (12.0 * s * fs).round(),
            Weight::Bold,
            r.warning,
            if dark { 0.24 } else { 0.12 },
            1.25 * s,
            if dark { 0.94 } else { 0.82 },
        )?;
        banner_bottom -= bh + (8.0 * s).round();
    }

    if let Some(banner) = &params.pam_banner {
        let clean_banner = sanitize_display_text(banner.message, MAX_PAM_BANNER_CHARS);
        if !clean_banner.is_empty() {
            let tint = match banner.kind {
                AuthMessageType::Error => r.error,
                AuthMessageType::Info => r.accent,
                AuthMessageType::Visible | AuthMessageType::Secret => r.secondary,
            };
            let est_h = (30.0 * s * fs.clamp(0.95, 1.18)).round();
            let top_y = (banner_bottom - est_h).max(base_selector_y + selector_h + (6.0 * s).round());
            draw_frosted_status_badge(
                cr,
                center_x,
                top_y,
                s,
                theme,
                &stacks.sans,
                &clean_banner,
                (12.5 * s * fs).round(),
                Weight::Semibold,
                tint,
                if dark { 0.18 } else { 0.12 },
                1.1 * s,
                if dark { 0.88 } else { 0.80 },
            )?;
        }
    }

    let submit_rect = draw_password_capsule(
        cr,
        capsule_rect,
        s,
        theme,
        locale,
        params.focus,
        params.hovered,
        &params.auth_state,
        &stacks.sans,
        &stacks.mono,
    )?;

    // Feedback pill directly beneath the capsule (power confirm takes visual precedence over error).
    let feedback_y = capsule_y + capsule_h + (14.0 * s).round();
    if let Some(action) = params.pending_power_confirm {
        let tint = match action {
            PowerAction::Reboot => r.warning,
            PowerAction::PowerOff => r.error,
        };
        draw_frosted_status_badge(
            cr,
            center_x,
            feedback_y,
            s,
            theme,
            &stacks.sans,
            power_confirm_banner_label(locale, action),
            (12.5 * s * fs).round(),
            Weight::Semibold,
            tint,
            if dark { 0.20 } else { 0.12 },
            1.2 * s,
            if dark { 0.92 } else { 0.84 },
        )?;
    } else if let GreeterAuthVisualState::Error {
        failed_attempts,
        detail,
        ..
    } = params.auth_state
    {
        let err_msg = error_feedback_message(locale, failed_attempts, detail);
        draw_frosted_status_badge(
            cr,
            center_x,
            feedback_y,
            s,
            theme,
            &stacks.sans,
            &err_msg,
            (13.0 * s * fs).round(),
            Weight::Semibold,
            r.error,
            0.12,
            1.0 * s,
            if dark { 0.90 } else { 0.82 },
        )?;
    }

    Ok((user_rect, session_rect, capsule_rect, submit_rect))
}

fn paint_footer_and_power(
    cr: &Context,
    params: &GreeterFrameParams<'_>,
    stacks: &FontStacks,
    geom: FrameGeometry,
) -> Result<(HitRect, HitRect), RenderError> {
    let FrameGeometry {
        w, h, s, vs, center_x, ..
    } = geom;
    let theme = params.theme;
    let locale = params.locale;

    // 4. Bottom Frosted Hint Pill + Right-Aligned Reboot / Power Off Action Pills.
    let footer_y = (h * 0.875).round();
    let footer_h = draw_footer_hint_pill(
        cr,
        center_x,
        footer_y,
        s,
        vs,
        theme,
        &stacks.sans,
        footer_hint_label(locale),
    )?;

    let margin = (32.0 * s).round();
    let power_right_edge = w - margin - (12.0 * s).round();
    let poweroff_rect = draw_power_action_pill(
        cr,
        power_right_edge,
        footer_y,
        footer_h,
        s,
        theme,
        &stacks.sans,
        poweroff_button_label(locale),
        PowerAction::PowerOff,
        params.hovered == Some(HoveredTarget::PowerOffPill),
        params.pending_power_confirm == Some(PowerAction::PowerOff),
    )?;
    let reboot_rect = draw_power_action_pill(
        cr,
        poweroff_rect.x - (10.0 * s).round(),
        footer_y,
        footer_h,
        s,
        theme,
        &stacks.sans,
        reboot_button_label(locale),
        PowerAction::Reboot,
        params.hovered == Some(HoveredTarget::RebootPill),
        params.pending_power_confirm == Some(PowerAction::Reboot),
    )?;

    Ok((reboot_rect, poweroff_rect))
}
