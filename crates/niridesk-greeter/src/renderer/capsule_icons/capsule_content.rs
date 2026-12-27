//! Password capsule entry point and inner state content (`Idle`, `Verifying`, `StartingSession`,
//! `Error`, `TypingVisible`, `TypingSecret`) for `niridesk-greeter::renderer::capsule_icons`.
//!
//! - **Owns**: `draw_password_capsule` and the visible/masked input layout branches.
//! - **Does NOT own**: Capsule elevation/rim/ring/spinner (`capsule_shell.rs`), submit keycap
//!   (`submit_keycap.rs`), standalone vector icon geometry (`vector_icons.rs`), or frame layout
//!   (`frame.rs`).
//! - **Safety & degradation boundary**: Non-finite/non-positive `rect` degrades to a no-op
//!   returning `HitRect::default()` without poisoning the Cairo `Context`. Non-finite scales,
//!   font sizes, and Pango widths are sanitized via `guards.rs`.

use std::f64::consts::TAU;

use cairo::Context;
use niridesk_backdrop::{
    capsule_corner_radius, create_pango_layout, set_rgb_alpha, show_pango_layout, theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL, tr};
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::RenderError;
use pango::{EllipsizeMode, FontDescription, Weight};

use super::super::chrome_widgets::draw_vertically_centered_text;
use super::super::types_copy::{
    GreeterAuthVisualState, GreeterFocus, HitRect, HoveredTarget, capsule_error_label,
    capsule_idle_placeholder, capsule_starting_label, capsule_verifying_label,
};
use super::capsule_shell::{draw_capsule_leading_icon, draw_capsule_shell};
use super::guards::{
    finite_or, safe_font_px, safe_font_scale, safe_hit_rect, safe_pango_width_i32, safe_radius,
    safe_scale, safe_stroke_width, sanitize_prompt_display, sanitize_visible_input,
};

const MAX_VISIBLE_PROMPT_CHARS: usize = 128;
const MAX_VISIBLE_INPUT_CHARS: usize = 256;
use super::submit_keycap::draw_submit_keycap;

#[allow(clippy::too_many_arguments)] // Cairo draw primitive takes explicit rect, theme, focus, auth, and font args (10 > 7).
pub(in super::super) fn draw_password_capsule(
    cr: &Context,
    rect: HitRect,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    focus: GreeterFocus,
    hovered: Option<HoveredTarget>,
    auth_state: &GreeterAuthVisualState<'_>,
    sans_stack: &str,
    mono_stack: &str,
) -> Result<HitRect, RenderError> {
    let Some(rect) = safe_hit_rect(rect) else {
        return Ok(HitRect::default());
    };
    let s = safe_scale(s);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = safe_font_scale(theme_font_scale(theme));
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let x = rect.x;
    let y = rect.y;
    let w = rect.w;
    let h = rect.h;
    let radius = safe_radius(capsule_corner_radius(theme, h, s), w.min(h) * 0.5);

    draw_capsule_shell(cr, rect, radius, s, theme, focus, hovered, auth_state)?;

    let icon_cx = x + (28.0 * s).round();
    let icon_cy = y + h * 0.5;
    draw_capsule_leading_icon(cr, icon_cx, icon_cy, s, theme, auth_state)?;

    let mut submit_rect = HitRect::default();
    let submit_hovered = hovered == Some(HoveredTarget::SubmitButton);

    match auth_state {
        GreeterAuthVisualState::Idle { .. } => {
            let fg = r
                .ink_muted
                .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y,
                h,
                capsule_idle_placeholder(locale, focus),
                sans_stack,
                safe_font_px((14.0 * s * fs).round(), 14.0),
                Weight::Medium,
                false,
                0.2 * s,
                fg,
                0.90,
                dark,
            );
        }
        GreeterAuthVisualState::Verifying { .. } => {
            let fg = r
                .success
                .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (8.0 * s),
                y,
                h,
                capsule_verifying_label(locale),
                sans_stack,
                safe_font_px((14.0 * s * fs).round(), 14.0),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                dark,
            );
        }
        GreeterAuthVisualState::StartingSession { .. } => {
            let fg = r
                .success
                .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (8.0 * s),
                y,
                h,
                capsule_starting_label(locale),
                sans_stack,
                safe_font_px((14.0 * s * fs).round(), 14.0),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                dark,
            );
        }
        GreeterAuthVisualState::Error { .. } => {
            let fg = r
                .error
                .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y,
                h,
                capsule_error_label(locale),
                sans_stack,
                safe_font_px((14.0 * s * fs).round(), 14.0),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                dark,
            );
        }
        GreeterAuthVisualState::TypingVisible { prompt, text } => {
            draw_typing_visible_content(
                cr, rect, icon_cy, s, fs, theme, locale, sans_stack, mono_stack, prompt, text,
            )?;
            submit_rect =
                draw_submit_keycap(cr, x, w, icon_cy, s, theme, mono_stack, submit_hovered)?;
        }
        GreeterAuthVisualState::TypingSecret { char_count } => {
            draw_typing_secret_content(cr, rect, icon_cy, s, fs, theme, mono_stack, *char_count)?;
            submit_rect =
                draw_submit_keycap(cr, x, w, icon_cy, s, theme, mono_stack, submit_hovered)?;
        }
    }

    Ok(submit_rect)
}

#[allow(clippy::too_many_arguments)] // Internal Cairo helper takes rect, scale, theme, fonts, prompt, and input (11 > 7).
fn draw_typing_visible_content(
    cr: &Context,
    rect: HitRect,
    icon_cy: f64,
    s: f64,
    fs: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    sans_stack: &str,
    mono_stack: &str,
    prompt: &str,
    text: &str,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let clean_text = sanitize_visible_input(text, MAX_VISIBLE_INPUT_CHARS);
    let clean_prompt = sanitize_prompt_display(prompt, MAX_VISIBLE_PROMPT_CHARS);
    let is_placeholder = clean_text.is_empty();
    let show_text = if is_placeholder {
        if !clean_prompt.is_empty() {
            clean_prompt.as_str()
        } else {
            tr(locale, "输入验证信息", "Enter verification response")
        }
    } else {
        clean_text.as_str()
    };
    let usable_left = rect.x + (52.0 * s);
    let usable_w = (rect.w - (108.0 * s)).max(40.0 * s);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(if is_placeholder {
        sans_stack
    } else {
        mono_stack
    });
    desc.set_weight(Weight::Medium);
    let font_px = safe_font_px((14.5 * s * fs).round(), 14.5);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_width(safe_pango_width_i32(usable_w));
    layout.set_ellipsize(EllipsizeMode::Start);
    layout.set_text(show_text);

    let (tw, th) = layout.pixel_size();
    let ty = (rect.y + (rect.h - f64::from(th)) * 0.5).round();
    let text_rgb = if is_placeholder {
        r.ink_muted
            .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    } else {
        r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    };
    set_rgb_alpha(cr, text_rgb, if is_placeholder { 0.88 } else { 0.98 });
    cr.move_to(usable_left, ty);
    show_pango_layout(cr, &layout);

    if !is_placeholder {
        let caret_x = (usable_left + f64::from(tw) + 2.0 * s).min(usable_left + usable_w);
        let caret_h = (18.0 * s * fs.clamp(0.95, 1.15)).round();
        set_rgb_alpha(cr, r.accent, 0.95);
        cr.rectangle(
            caret_x,
            (icon_cy - caret_h * 0.5).round(),
            safe_stroke_width(2.0 * s, 1.5),
            caret_h.max(1.0),
        );
        cr.fill()?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // Internal Cairo helper takes rect, scale, theme, font, and dot count (8 > 7).
fn draw_typing_secret_content(
    cr: &Context,
    rect: HitRect,
    icon_cy: f64,
    s: f64,
    fs: f64,
    theme: &ResolvedTheme,
    mono_stack: &str,
    char_count: usize,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let visible_dots = char_count.clamp(1, 14);
    let dot_r = 4.0 * s;
    let usable_left = rect.x + (52.0 * s);
    let usable_right = rect.x + rect.w - (88.0 * s);
    let usable_w = (usable_right - usable_left).max(40.0 * s);
    let base_step = 16.5 * s;
    let step = if visible_dots > 1 {
        let denom = (visible_dots - 1) as f64;
        finite_or(base_step.min(usable_w / denom), base_step)
    } else {
        base_step
    };
    let total_dots_w = (visible_dots.saturating_sub(1) as f64) * step;
    let center_track = (usable_left + usable_right) * 0.5;
    let start_x = center_track - total_dots_w * 0.5;

    cr.save()?;
    cr.set_antialias(cairo::Antialias::Best);
    for i in 0..visible_dots {
        let dx = start_x + (i as f64) * step;
        let is_latest = i + 1 == visible_dots;
        if is_latest {
            cr.arc(dx, icon_cy, dot_r * 1.85, 0.0, TAU);
            set_rgb_alpha(cr, r.accent, 0.20);
            cr.fill()?;
        }
        let col = if is_latest { r.accent } else { r.ink };
        let rad = if is_latest { dot_r * 1.15 } else { dot_r };
        cr.arc(dx, icon_cy, rad, 0.0, TAU);
        set_rgb_alpha(cr, col, if is_latest { 1.0 } else { 0.90 });
        cr.fill()?;
    }
    cr.restore()?;

    if char_count > 14 {
        let extra = format!("+{}", char_count - 14);
        let extra_fg = r
            .ink_secondary
            .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
        draw_vertically_centered_text(
            cr,
            rect.x + rect.w - (64.0 * s),
            rect.y,
            rect.h,
            &extra,
            mono_stack,
            safe_font_px((11.5 * s * fs).round(), 11.5),
            Weight::Bold,
            true,
            0.0,
            extra_fg,
            0.92,
            dark,
        );
    }
    Ok(())
}
