//! Full greeter frame compositor, SHM buffer writer, offscreen PNG preview, and shake helper
//! for `niridesk-greeter::renderer`.

use std::path::Path;

use cairo::{Context, Format, ImageSurface, Operator};
use niridesk_backdrop::{
    draw_centered_text_inner, draw_contrast_scrim_halo, hero_clock_colon_rise_ratio,
    hero_font_scale, optical_scale as greeter_optical_scale, pango_weight_from_u16, rounded_rect,
    set_rgb_alpha, theme_font_scale,
};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::{RenderError, error_shake_offset_px};
use pango::Weight;

use super::capsule_icons::draw_password_capsule;
use super::chrome_widgets::{
    draw_battery_badge, draw_footer_hint_pill, draw_frosted_status_badge, draw_layout_short_pill,
    draw_power_action_pill, draw_selector_pill, draw_status_overline_badge,
    draw_top_corner_captions, sanitize_display_text,
};

const MAX_CLOCK_TIME_CHARS: usize = 16;
const MAX_DATE_SUBTITLE_CHARS: usize = 96;

/// Sanitize hero clock time and date subtitle strings using the greeter's whitespace-first
/// Bidi/control sanitizer before handing them to Pango/Cairo.
pub(super) fn sanitize_clock_display_fields(hh_mm: &str, date_subtitle: &str) -> (String, String) {
    (
        sanitize_display_text(hh_mm, MAX_CLOCK_TIME_CHARS),
        sanitize_display_text(date_subtitle, MAX_DATE_SUBTITLE_CHARS),
    )
}
use super::types_copy::{
    GreeterAuthVisualState, GreeterBackdropCache, GreeterFocus, GreeterFrameParams,
    GreeterHitMap, HitRect, HoveredTarget, capslock_badge_label, error_feedback_message,
    footer_hint_label, power_confirm_banner_label, poweroff_button_label, reboot_button_label,
};
use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::session::SessionKind;

/// returning exact physical-pixel hit regions for pointer interaction.
/// Paint a complete 4K frosted-glass greeter frame onto `cr` using pre-built `backdrop`.
pub fn paint_greeter_frame(
    cr: &Context,
    backdrop: &GreeterBackdropCache,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
    let (pw, ph) = backdrop.dimensions();
    let w = f64::from(pw);
    let h = f64::from(ph);
    let s = params.scale_factor.clamp(0.75, 4.0);
    let theme = params.theme;
    let locale = params.locale;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    // 1. O(1) blit of pre-blurred & triangular-dithered backdrop.
    cr.set_operator(Operator::Source);
    cr.set_source_surface(backdrop.surface(), 0.0, 0.0)?;
    cr.paint()?;
    cr.set_operator(Operator::Over);

    let center_x = (w * 0.5).round();
    let mono_stack = format!("{}, {}", theme.mono_family, theme.cjk_fallback_family);
    let display_stack = format!(
        "{}, {}, {}",
        theme.display_family, theme.mono_family, theme.cjk_fallback_family
    );
    let sans_stack = match locale {
        UiLocale::ZhCn => format!("{}, {}", theme.cjk_fallback_family, theme.ui_sans_family),
        UiLocale::EnUs => format!("{}, {}", theme.ui_sans_family, theme.cjk_fallback_family),
    };

    let vs = greeter_optical_scale(h, s);
    draw_top_corner_captions(cr, w, s, vs, theme, locale, &sans_stack);
    let default_right_edge = w - (32.0 * s).round() - (12.0 * s).round();
    let (layout_right_edge, layout_center_y) = if let Some(battery) = params.battery {
        let (bat_left_x, bat_cy) = draw_battery_badge(cr, w, s, theme, &sans_stack, battery)?;
        (bat_left_x - (8.0 * s).round(), Some(bat_cy))
    } else {
        (default_right_edge, None)
    };
    if let Some(layout_tag) = params.layout_short_name
        && !layout_tag.trim().is_empty()
    {
        draw_layout_short_pill(
            cr,
            layout_right_edge,
            layout_center_y,
            s,
            theme,
            &sans_stack,
            layout_tag.trim(),
        )?;
    }

    // Soft readability scrim halos over bright wallpapers.
    let scrim_rgb = if dark {
        r.surface_sunken
    } else {
        r.surface_card
    };
    draw_contrast_scrim_halo(
        cr,
        center_x,
        (h * 0.255).round(),
        (320.0 * s).round(),
        scrim_rgb,
        if dark { 0.40 } else { 0.34 },
    )?;
    draw_contrast_scrim_halo(
        cr,
        center_x,
        (h * 0.67).round(),
        (330.0 * s).round(),
        scrim_rgb,
        if dark { 0.40 } else { 0.32 },
    )?;

    // 2. Upper-Center Hero Clock & Strict Single-Language Date Block.
    let fs = theme_font_scale(theme);
    let fs_hero = hero_font_scale(theme);
    let overline_y = (h * 0.145).round();
    draw_status_overline_badge(
        cr,
        center_x,
        overline_y,
        s,
        theme,
        locale,
        params.focus,
        &params.auth_state,
        &sans_stack,
    );

    let clock_px = (124.0 * vs * fs_hero).round();
    let clock_y = overline_y + (36.0 * s * fs.clamp(0.95, 1.2)).round();
    let (clock_hh_mm, clock_date_subtitle) =
        sanitize_clock_display_fields(&params.clock.hh_mm, &params.clock.date_subtitle);
    let (_, clock_h) = draw_centered_text_inner(
        cr,
        center_x,
        clock_y,
        None,
        &clock_hh_mm,
        &display_stack,
        clock_px,
        pango_weight_from_u16(theme.headline_weight.max(700)),
        true,
        false,
        -1.5 * s,
        hero_clock_colon_rise_ratio(theme),
        r.ink,
        1.0,
        if dark { 0.42 } else { 0.24 },
        dark,
    );

    let date_y = clock_y + clock_h + (8.0 * s).round();
    let (_, date_h) = draw_centered_text_inner(
        cr,
        center_x,
        date_y,
        None,
        &clock_date_subtitle,
        &sans_stack,
        (19.0 * vs * fs).round(),
        Weight::Medium,
        true,
        true,
        0.8 * s,
        0.0,
        r.ink_secondary,
        0.94,
        if dark { 0.30 } else { 0.20 },
        dark,
    );

    let rule_w = (56.0 * s).round();
    let rule_h = (2.0 * s).round().max(2.0);
    let rule_y = date_y + date_h + (16.0 * s).round();
    rounded_rect(
        cr,
        center_x - rule_w * 0.5,
        rule_y,
        rule_w,
        rule_h,
        rule_h * 0.5,
    );
    set_rgb_alpha(cr, r.accent, 0.88);
    cr.fill()?;

    // 3. Lower-Center Identity / Session Selector Row + Input Capsule.
    let capsule_w = (456.0 * s).round().min(w - (64.0 * s).round());
    let capsule_h = (58.0 * s * fs.clamp(0.95, 1.18)).round();
    let shake_dx = match params.auth_state {
        GreeterAuthVisualState::Error {
            shake_offset_px, ..
        } => (shake_offset_px * s).round(),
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
    let half_w = ((capsule_w - selector_gap) * 0.5).floor();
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
        w: capsule_w - half_w - selector_gap,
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
        &sans_stack,
        &mono_stack,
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
        &sans_stack,
        &mono_stack,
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
            &sans_stack,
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

    if let Some(banner) = &params.pam_banner
        && !banner.message.trim().is_empty()
    {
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
            &sans_stack,
            banner.message.trim(),
            (12.5 * s * fs).round(),
            Weight::Semibold,
            tint,
            if dark { 0.18 } else { 0.12 },
            1.1 * s,
            if dark { 0.88 } else { 0.80 },
        )?;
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
        &sans_stack,
        &mono_stack,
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
            &sans_stack,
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
            &sans_stack,
            &err_msg,
            (13.0 * s * fs).round(),
            Weight::Semibold,
            r.error,
            0.12,
            1.0 * s,
            if dark { 0.90 } else { 0.82 },
        )?;
    }

    // 4. Bottom Frosted Hint Pill + Right-Aligned Reboot / Power Off Action Pills.
    let footer_y = (h * 0.875).round();
    let footer_h = draw_footer_hint_pill(
        cr,
        center_x,
        footer_y,
        s,
        vs,
        theme,
        &sans_stack,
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
        &sans_stack,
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
        &sans_stack,
        reboot_button_label(locale),
        PowerAction::Reboot,
        params.hovered == Some(HoveredTarget::RebootPill),
        params.pending_power_confirm == Some(PowerAction::Reboot),
    )?;

    Ok(GreeterHitMap {
        user_pill: user_rect,
        session_pill: session_rect,
        input_capsule: capsule_rect,
        submit_button: submit_rect,
        reboot_pill: reboot_rect,
        poweroff_pill: poweroff_rect,
    })
}

/// Render a greeter frame directly into a pre-allocated Wayland `ARGB8888` byte slice
/// (`stride = phys_width * 4`) and return exact physical-pixel hit regions.
pub fn render_greeter_into_shm_buffer(
    shm_slice: &mut [u8],
    backdrop: &GreeterBackdropCache,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
    let (pw, ph) = backdrop.dimensions();
    let stride = Format::ARgb32
        .stride_for_width(pw as u32)
        .map_err(RenderError::Cairo)?;
    let expected = (stride as usize) * (ph as usize);
    if shm_slice.len() < expected {
        return Err(RenderError::InvalidDimensions {
            width: pw,
            height: ph,
        });
    }

    // SAFETY: `shm_slice` has at least `stride * ph` writable bytes and outlives `surf` + `flush()`.
    let raw_surf = unsafe {
        cairo::ffi::cairo_image_surface_create_for_data(
            shm_slice.as_mut_ptr(),
            Format::ARgb32.into(),
            pw,
            ph,
            stride,
        )
    };
    // SAFETY: `cairo_image_surface_create_for_data` returns an owned `cairo_surface_t*`.
    let surf = unsafe { ImageSurface::from_raw_full(raw_surf) }?;
    let hit_map = {
        let cr = Context::new(&surf)?;
        paint_greeter_frame(&cr, backdrop, params)?
    };
    surf.flush();
    Ok(hit_map)
}

/// Render an offscreen 4K PNG preview (`--preview-png <path>`) without connecting to Wayland or `greetd`.
pub fn render_greeter_preview_png(
    output_path: &Path,
    phys_width: i32,
    phys_height: i32,
    wallpaper_path: Option<&Path>,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
    let backdrop = GreeterBackdropCache::build(
        phys_width,
        phys_height,
        params.scale_factor,
        params.theme,
        wallpaper_path,
    )?;
    let surface = ImageSurface::create(Format::ARgb32, phys_width, phys_height)?;
    let hit_map = {
        let cr = Context::new(&surface)?;
        paint_greeter_frame(&cr, &backdrop, params)?
    };
    surface.flush();

    let mut png_bytes = Vec::new();
    surface.write_to_png(&mut png_bytes)?;
    niridesk_sys::fs_safe::atomic_write_bytes_strict(output_path, &png_bytes, 0o600, true)?;
    Ok(hit_map)
}

/// Re-export `niridesk-lock`'s damped shake helper for the Wayland animation loop.
pub fn compute_error_shake_px(
    elapsed_secs: f64,
    duration_secs: f64,
    reduced_motion: bool,
) -> f64 {
    error_shake_offset_px(elapsed_secs, duration_secs, reduced_motion)
}

#[cfg(test)]
mod tests {
    use super::sanitize_clock_display_fields;

    #[test]
    fn sanitize_clock_display_fields_strips_bidi_and_collapses_whitespace_first() {
        let (hh_mm, date) = sanitize_clock_display_fields("09:42", "Friday, December 25");
        assert_eq!(hh_mm, "09:42");
        assert_eq!(date, "Friday, December 25");

        let (hh_mm_dirty, date_dirty) = sanitize_clock_display_fields(
            "\u{202E}09\t:\n42\x07",
            "  Fri\n\t\u{0085}\u{2066}Dec\x1b 25\u{061C}  ",
        );
        assert_eq!(hh_mm_dirty, "09 : 42");
        assert_eq!(date_dirty, "Fri Dec 25");
    }
}

