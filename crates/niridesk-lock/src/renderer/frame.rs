//! Full lockscreen frame compositor, SHM buffer writer, and offscreen PNG preview renderer for
//! `niridesk-lock::renderer`.

use std::path::Path;

use cairo::{Context, Format, ImageSurface, Operator};
use niridesk_backdrop::{
    BackdropCache, RenderError, draw_centered_text, draw_centered_text_inner,
    draw_contrast_scrim_halo, hero_clock_colon_rise_ratio, hero_font_scale,
    optical_scale as lockscreen_optical_scale, pango_weight_from_u16, rounded_rect,
    set_rgb_alpha, theme_font_scale,
};
use niridesk_ipc::UiLocale;
use pango::Weight;
use crate::media_status::MediaHitTargets;

use super::capsule_chrome::{
    draw_error_feedback_pill, draw_footer_pill, draw_password_capsule,
    draw_status_overline_badge,
};
use super::status_media::{
    draw_battery_badge, draw_input_status_row, draw_now_playing_pill, draw_top_corner_captions,
};
use super::types_copy::{
    AuthVisualState, LockFrameExtras, LockFrameParams, error_feedback_message, footer_hint_label,
};

/// Paint a complete lockscreen frame onto `cr` using pre-built `backdrop` (`phys_width x phys_height`).
pub fn paint_lockscreen_frame(
    cr: &Context,
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
) -> Result<(), RenderError> {
    paint_lockscreen_frame_with_detail(cr, backdrop, params, None)
}

/// Paint a lockscreen frame with an optional sanitized, single-language PAM error detail string
/// (e.g., lockout or expiry guidance) while preserving the existing `LockFrameParams` signature.
pub fn paint_lockscreen_frame_with_detail(
    cr: &Context,
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
    error_detail: Option<&str>,
) -> Result<(), RenderError> {
    let _ = paint_lockscreen_frame_full(
        cr,
        backdrop,
        params,
        error_detail,
        LockFrameExtras::default(),
    )?;
    Ok(())
}

/// Paint a complete lockscreen frame including optional hardware battery badge and frosted
/// Now-Playing MPRIS pill, returning physical-pixel hit boxes when the media pill is visible.
pub fn paint_lockscreen_frame_full(
    cr: &Context,
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
    error_detail: Option<&str>,
    extras: LockFrameExtras<'_>,
) -> Result<Option<MediaHitTargets>, RenderError> {
    let (pw, ph) = backdrop.dimensions();
    let w = f64::from(pw);
    let h = f64::from(ph);
    let s = if params.scale_factor.is_finite() {
        params.scale_factor.clamp(0.75, 4.0)
    } else {
        1.0
    };
    let theme = params.theme;
    let locale = params.locale;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    // 1. Blit pre-composited full-bleed wallpaper + vignette backdrop in O(1).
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

    let vs = lockscreen_optical_scale(h, s);
    draw_top_corner_captions(cr, w, s, vs, theme, locale, &sans_stack);
    if let Some(battery) = extras.battery {
        draw_battery_badge(cr, w, s, theme, &sans_stack, battery)?;
    }

    // Subtle soft readability halos behind the clock/date & password capsule over bright wallpapers.
    let scrim_rgb = if dark {
        r.surface_sunken
    } else {
        r.surface_card
    };
    draw_contrast_scrim_halo(
        cr,
        center_x,
        (h * 0.275).round(),
        (320.0 * s).round(),
        scrim_rgb,
        if dark { 0.40 } else { 0.34 },
    )?;
    draw_contrast_scrim_halo(
        cr,
        center_x,
        (h * 0.74).round(),
        (290.0 * s).round(),
        scrim_rgb,
        if dark { 0.38 } else { 0.30 },
    )?;

    // 2. Upper-Center Swiss Architectural Clock & Single-Language Date Block (`y ≈ 19%..36%`).
    let raw_fs = theme_font_scale(theme);
    let fs = if raw_fs.is_finite() && raw_fs > 0.0 {
        raw_fs
    } else {
        1.0
    };
    let fs_hero = hero_font_scale(theme);
    let overline_y = (h * 0.175).round();
    draw_status_overline_badge(
        cr,
        center_x,
        overline_y,
        s,
        theme,
        locale,
        &params.auth_state,
        &sans_stack,
    );

    let clock_px = (124.0 * vs * fs_hero).round();
    let clock_y = overline_y + (38.0 * s * fs.clamp(0.95, 1.2)).round();
    let (_, clock_h) = draw_centered_text_inner(
        cr,
        center_x,
        clock_y,
        None,
        &params.clock.hh_mm,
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
    let (_, date_h) = draw_centered_text(
        cr,
        center_x,
        date_y,
        &params.clock.date_subtitle,
        &sans_stack,
        (19.0 * vs * fs).round(),
        Weight::Medium,
        true,
        0.8 * s,
        r.ink_secondary,
        0.94,
        if dark { 0.30 } else { 0.20 },
        dark,
    );

    // Precision 2px architectural accent rule beneath the date subtitle.
    let rule_w = (56.0 * s).round();
    let rule_h = (2.0 * s).round().max(2.0);
    let rule_y = date_y + date_h + (18.0 * s).round();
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

    // 3. Lower-Third Tactile Password Capsule (`416 x 58` base logical @ `y = 68%`, font-scale aware).
    let pill_w = (416.0 * s).round();
    let pill_h = (58.0 * s * fs.clamp(0.95, 1.18)).round();
    let shake_dx = match params.auth_state {
        AuthVisualState::Error {
            shake_offset_px, ..
        } => {
            let dx = (shake_offset_px * s).round();
            if dx.is_finite() { dx } else { 0.0 }
        }
        _ => 0.0,
    };
    let pill_x = (center_x - pill_w * 0.5 + shake_dx).round();
    let pill_y = (h * 0.68).round();
    let status_row_y = pill_y - (46.0 * s).round();
    let has_status_row = params.caps_lock_active
        || params
            .layout_short_name
            .is_some_and(|t| !t.trim().is_empty());

    // 2b. Optional Frosted Now-Playing MPRIS Pill nestled between accent rule and password row.
    // Guarded vertically so tiny preview windows never overlap the clock rule or Caps-Lock row.
    let mut media_hit_targets = None;
    if let Some(track) = extras.media {
        let est_media_h = (60.0 * s * fs.clamp(0.95, 1.15)).round();
        let media_y = (rule_y + (20.0 * s).round()).max((h * 0.495).round());
        let lower_guard_y = if has_status_row { status_row_y } else { pill_y };
        if media_y + est_media_h <= lower_guard_y - (10.0 * s).round() {
            media_hit_targets = Some(draw_now_playing_pill(
                cr,
                center_x,
                media_y,
                w,
                s,
                theme,
                locale,
                &sans_stack,
                track,
                extras.hovered_media_btn,
            )?);
        }
    }

    draw_input_status_row(
        cr,
        center_x,
        status_row_y,
        s,
        theme,
        locale,
        &sans_stack,
        params.caps_lock_active,
        params.layout_short_name,
    )?;

    draw_password_capsule(
        cr,
        pill_x,
        pill_y,
        pill_w,
        pill_h,
        s,
        theme,
        locale,
        &params.auth_state,
        &sans_stack,
        &mono_stack,
    )?;

    if let AuthVisualState::Error {
        failed_attempts, ..
    } = params.auth_state
    {
        let err_msg = match error_detail.map(str::trim).filter(|s| !s.is_empty()) {
            Some(detail) => detail.to_string(),
            None => error_feedback_message(locale, failed_attempts),
        };
        draw_error_feedback_pill(
            cr,
            center_x,
            pill_y + pill_h + (14.0 * s).round(),
            s,
            theme,
            &sans_stack,
            &err_msg,
        )?;
    }

    // 4. Bottom Session Identity & Keyboard Hint Frosted Footer Pill (`y ≈ 88%`).
    let footer_y = (h * 0.875).round();
    let identity_text = footer_hint_label(locale, params.username);
    draw_footer_pill(
        cr,
        center_x,
        footer_y,
        s,
        vs,
        theme,
        &sans_stack,
        &identity_text,
    )?;

    Ok(media_hit_targets)
}

/// Render a lockscreen frame directly into a pre-allocated Wayland `ARGB8888` byte slice
/// (`stride = phys_width * 4`).
pub fn render_into_shm_buffer(
    shm_slice: &mut [u8],
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
) -> Result<(), RenderError> {
    render_into_shm_buffer_with_detail(shm_slice, backdrop, params, None)
}

/// Render a lockscreen frame into an `ARGB8888` SHM buffer with an optional sanitized PAM status
/// message shown inside the error feedback pill.
pub fn render_into_shm_buffer_with_detail(
    shm_slice: &mut [u8],
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
    error_detail: Option<&str>,
) -> Result<(), RenderError> {
    let _ = render_into_shm_buffer_full(
        shm_slice,
        backdrop,
        params,
        error_detail,
        LockFrameExtras::default(),
    )?;
    Ok(())
}

/// Render a lockscreen frame including optional battery badge and Now-Playing MPRIS pill into an
/// `ARGB8888` SHM buffer, returning physical-pixel media control hit boxes when rendered.
pub fn render_into_shm_buffer_full(
    shm_slice: &mut [u8],
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
    error_detail: Option<&str>,
    extras: LockFrameExtras<'_>,
) -> Result<Option<MediaHitTargets>, RenderError> {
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
    // SAFETY: `cairo_image_surface_create_for_data` always returns a valid surface pointer.
    let surf = unsafe { ImageSurface::from_raw_full(raw_surf) }?;
    let targets = {
        let cr = Context::new(&surf)?;
        paint_lockscreen_frame_full(&cr, backdrop, params, error_detail, extras)?
    };
    surf.flush();
    Ok(targets)
}

/// Render an offscreen PNG preview (`--render-preview <output.png>`) at exact `(phys_width, phys_height)`
/// without touching or locking the host Wayland session.
pub fn render_offscreen_preview_png(
    output_path: &Path,
    phys_width: i32,
    phys_height: i32,
    wallpaper_path: Option<&Path>,
    params: &LockFrameParams<'_>,
) -> Result<(), RenderError> {
    let backdrop = BackdropCache::build(
        phys_width,
        phys_height,
        params.scale_factor,
        params.theme,
        wallpaper_path,
    )?;
    let surface = ImageSurface::create(Format::ARgb32, phys_width, phys_height)?;
    {
        let cr = Context::new(&surface)?;
        paint_lockscreen_frame(&cr, &backdrop, params)?;
    }
    surface.flush();

    let mut png_bytes = Vec::new();
    surface.write_to_png(&mut png_bytes)?;
    niridesk_sys::fs_safe::atomic_write_bytes_strict(output_path, &png_bytes, 0o600, true)?;
    Ok(())
}

