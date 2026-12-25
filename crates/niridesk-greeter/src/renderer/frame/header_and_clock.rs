//! Backdrop blit, top chrome badges, contrast scrim halos, status overline, hero clock,
//! date subtitle, and accent rule rendering for `niridesk-greeter::renderer::frame`.
//!
//! - **Owns**: `FontStacks` resolution, O(1) backdrop blit, corner captions, battery & keyboard
//!   layout badges, readability scrim halos, and upper-center hero clock + date + rule layout.
//! - **Does NOT own**: Lower-center selectors, password capsule, feedback/footer/power pills
//!   (`controls_and_footer.rs`), or SHM/PNG output sinks (`output.rs`).
//! - **Safety & degradation boundary**: Zero `unsafe`, zero GTK/Adw dependencies. Clock and date
//!   strings are sanitized via `sanitize_clock_display_fields` before Pango layout, and optical
//!   scale is guarded against non-finite values.

use cairo::{Context, Operator};
use niridesk_backdrop::{
    draw_centered_text_inner, draw_contrast_scrim_halo, hero_clock_colon_rise_ratio,
    pango_weight_from_u16, rounded_rect, set_rgb_alpha,
};
use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::RenderError;
use pango::Weight;

use super::super::chrome_widgets::{
    draw_battery_badge, draw_layout_short_pill, draw_status_overline_badge,
    draw_top_corner_captions,
};
use super::super::types_copy::{GreeterBackdropCache, GreeterFrameParams};
use super::guards::{finite_or, sanitize_clock_display_fields};

/// Pre-formatted Pango font family fallback stacks for a resolved theme and locale.
pub(super) struct FontStacks {
    pub(super) mono: String,
    pub(super) display: String,
    pub(super) sans: String,
}

impl FontStacks {
    /// Build mono, display, and locale-ordered sans stacks from `theme` and `locale`.
    pub(super) fn from_theme_locale(theme: &ResolvedTheme, locale: UiLocale) -> Self {
        let mono = format!("{}, {}", theme.mono_family, theme.cjk_fallback_family);
        let display = format!(
            "{}, {}, {}",
            theme.display_family, theme.mono_family, theme.cjk_fallback_family
        );
        let sans = match locale {
            UiLocale::ZhCn => format!("{}, {}", theme.cjk_fallback_family, theme.ui_sans_family),
            UiLocale::EnUs => format!("{}, {}", theme.ui_sans_family, theme.cjk_fallback_family),
        };
        Self {
            mono,
            display,
            sans,
        }
    }
}

/// Pre-validated physical-pixel dimensions and optical/font scale metrics for one frame pass.
#[derive(Clone, Copy)]
pub(super) struct FrameGeometry {
    pub(super) w: f64,
    pub(super) h: f64,
    pub(super) s: f64,
    pub(super) vs: f64,
    pub(super) fs: f64,
    pub(super) fs_hero: f64,
    pub(super) center_x: f64,
}

/// Blit the pre-blurred backdrop and draw top-corner captions, optional battery/layout badges,
/// and soft contrast scrim halos behind the clock and input zones.
pub(super) fn paint_backdrop_and_chrome(
    cr: &Context,
    backdrop: &GreeterBackdropCache,
    params: &GreeterFrameParams<'_>,
    stacks: &FontStacks,
    geom: FrameGeometry,
) -> Result<(), RenderError> {
    let FrameGeometry {
        w, h, s, vs, center_x, ..
    } = geom;
    let theme = params.theme;
    let locale = params.locale;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    // 1. O(1) blit of pre-blurred & triangular-dithered backdrop.
    cr.set_operator(Operator::Source);
    cr.set_source_surface(backdrop.surface(), 0.0, 0.0)?;
    cr.paint()?;
    cr.set_operator(Operator::Over);

    draw_top_corner_captions(cr, w, s, vs, theme, locale, &stacks.sans);
    let default_right_edge = w - (32.0 * s).round() - (12.0 * s).round();
    let (layout_right_edge, layout_center_y) = if let Some(battery) = params.battery {
        let (bat_left_x, bat_cy) = draw_battery_badge(cr, w, s, theme, &stacks.sans, battery)?;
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
            &stacks.sans,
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

    Ok(())
}

/// Draw the upper-center status overline badge, sanitized hero clock, strict single-language
/// date subtitle, and short accent rule.
///
/// Returns the rule's top `y` coordinate in physical pixels so the selector row never overlaps.
pub(super) fn paint_hero_clock_block(
    cr: &Context,
    params: &GreeterFrameParams<'_>,
    stacks: &FontStacks,
    geom: FrameGeometry,
) -> Result<f64, RenderError> {
    let FrameGeometry {
        h,
        s,
        vs,
        fs,
        fs_hero,
        center_x,
        ..
    } = geom;
    let theme = params.theme;
    let locale = params.locale;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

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
        &stacks.sans,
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
        &stacks.display,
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

    let date_y = clock_y + finite_or(clock_h, 0.0) + (8.0 * s).round();
    let (_, date_h) = draw_centered_text_inner(
        cr,
        center_x,
        date_y,
        None,
        &clock_date_subtitle,
        &stacks.sans,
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
    let rule_y = date_y + finite_or(date_h, 0.0) + (16.0 * s).round();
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

    Ok(rule_y)
}
