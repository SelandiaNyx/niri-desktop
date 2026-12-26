//! Corner captions, battery badge, Caps-Lock/XKB input status row, and MPRIS now-playing pill
//! renderers for `niridesk-lock::renderer`.

use std::f64::consts::TAU;

use cairo::Context;
use niridesk_backdrop::{
    BatteryBadgeSpec, RenderError, capsule_corner_radius, control_corner_radius,
    create_pango_layout, draw_battery_badge as draw_shared_battery_badge,
    draw_liquid_glass_specular_rim, glass_surface_alpha, pill_corner_radius, rounded_rect,
    set_rgb_alpha, show_pango_layout, theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_ipc::UiLocale;
use pango::{AttrInt, AttrList, FontDescription, Weight};

use super::types_copy::{capslock_badge_label, top_right_theme_caption};
use crate::media_status::{
    BatteryChargeState, BatterySnapshot, HitRect, MediaControlAction, MediaHitTargets,
    NowPlayingSnapshot,
};

pub(super) fn draw_top_corner_captions(
    cr: &Context,
    w: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    cjk_sans_stack: &str,
) {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = { let v = theme_font_scale(theme); if v.is_finite() && v > 0.0 { v } else { 1.0 } };
    let margin = (32.0 * s).round();
    let header_px = (12.5 * vs * fs).round();
    let shadow_rgb = if dark { Rgb::BLACK } else { Rgb::WHITE };
    let shadow_alpha = if dark { 0.38 } else { 0.40 };
    let shadow_dy = (1.0 * s).round().max(1.0);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(cjk_sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size(header_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));

    let attrs = AttrList::new();
    attrs.insert(AttrInt::new_letter_spacing(
        (0.7 * s * f64::from(pango::SCALE)) as i32,
    ));
    layout.set_attributes(Some(&attrs));

    let left_x = margin + (12.0 * s).round();
    let top_y = margin + (8.0 * s).round();
    layout.set_text("NiriDesk");
    set_rgb_alpha(cr, shadow_rgb, shadow_alpha);
    cr.move_to(left_x, top_y + shadow_dy);
    show_pango_layout(cr, &layout);
    set_rgb_alpha(cr, r.ink, 0.88);
    cr.move_to(left_x, top_y);
    show_pango_layout(cr, &layout);

    let right_text = top_right_theme_caption(locale, theme);
    layout.set_text(&right_text);
    let (rw, rh) = layout.pixel_size();
    let right_x = w - margin - (12.0 * s).round() - f64::from(rw);
    let right_y = top_y;
    set_rgb_alpha(cr, shadow_rgb, shadow_alpha);
    cr.move_to(right_x, right_y + shadow_dy);
    show_pango_layout(cr, &layout);
    set_rgb_alpha(cr, r.ink, 0.88);
    cr.move_to(right_x, right_y);
    show_pango_layout(cr, &layout);
    let _ = rh;
}

pub(super) fn draw_battery_badge(
    cr: &Context,
    w: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    battery: &BatterySnapshot,
) -> Result<(), RenderError> {
    let spec = BatteryBadgeSpec {
        label: battery.percent_label(),
        percent: battery.percent,
        charging: battery.state.is_charging(),
        full: matches!(battery.state, BatteryChargeState::Full),
        low: battery.state.is_low_warning(battery.percent),
    };
    let _ = draw_shared_battery_badge(cr, w, s, theme, sans_stack, &spec)?;
    Ok(())
}

/// Draw the centered Caps-Lock warning and/or XKB layout micro-pill row directly above the
/// password capsule so users always catch active Caps Lock or non-primary layouts before typing.
#[allow(clippy::too_many_arguments)] // Cairo row helper takes explicit layout, theme, locale, and indicator args (9 > 7).
pub(super) fn draw_input_status_row(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    sans_stack: &str,
    caps_lock_active: bool,
    layout_short_name: Option<&str>,
) -> Result<(), RenderError> {
    let layout_tag = layout_short_name.map(str::trim).filter(|t| !t.is_empty());
    if !caps_lock_active && layout_tag.is_none() {
        return Ok(());
    }

    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = { let v = theme_font_scale(theme); if v.is_finite() && v > 0.0 { v } else { 1.0 } };
    let pad_x = (13.0 * s).round();
    let pad_y = (5.0 * s).round();
    let gap = (8.0 * s).round();

    let caps_layout = caps_lock_active.then(|| {
        let l = create_pango_layout(cr);
        let mut d = FontDescription::new();
        d.set_family(sans_stack);
        d.set_weight(Weight::Bold);
        d.set_absolute_size((12.0 * s * fs).round() * f64::from(pango::SCALE));
        l.set_font_description(Some(&d));
        l.set_text(capslock_badge_label(locale));
        let (tw, th) = l.pixel_size();
        (l, f64::from(tw) + pad_x * 2.0, f64::from(th) + pad_y * 2.0)
    });

    let tag_layout = layout_tag.map(|tag| {
        let l = create_pango_layout(cr);
        let mut d = FontDescription::new();
        d.set_family(sans_stack);
        d.set_weight(Weight::Semibold);
        d.set_absolute_size((11.5 * s * fs).round() * f64::from(pango::SCALE));
        l.set_font_description(Some(&d));
        let attrs = AttrList::new();
        attrs.insert(AttrInt::new_letter_spacing(
            (0.6 * s * f64::from(pango::SCALE)) as i32,
        ));
        l.set_attributes(Some(&attrs));
        l.set_text(tag);
        let (tw, th) = l.pixel_size();
        let dot_space = (10.0 * s).round();
        (
            l,
            f64::from(tw) + pad_x * 2.0 + dot_space,
            f64::from(th) + pad_y * 2.0,
        )
    });

    let total_w = match (&caps_layout, &tag_layout) {
        (Some((_, cw, _)), Some((_, lw, _))) => cw + gap + lw,
        (Some((_, cw, _)), None) => *cw,
        (None, Some((_, lw, _))) => *lw,
        (None, None) => return Ok(()),
    };
    let row_h = match (&caps_layout, &tag_layout) {
        (Some((_, _, ch)), Some((_, _, lh))) => ch.max(*lh),
        (Some((_, _, ch)), None) => *ch,
        (None, Some((_, _, lh))) => *lh,
        (None, None) => return Ok(()),
    };

    let mut cursor_x = (center_x - total_w * 0.5).round();
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };

    if let Some((l, bw, bh)) = caps_layout {
        let by = top_y + (row_h - bh) * 0.5;
        let radius = pill_corner_radius(theme, bh, s);
        let tint_alpha = if dark { 0.24 } else { 0.12 };
        let base_fill = r.surface_card.mix(r.warning, tint_alpha);
        let text_color = r.warning.enforce_contrast(pole, base_fill, WCAG_AA_NORMAL);

        rounded_rect(cr, cursor_x, by, bw, bh, radius);
        set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.96, true));
        cr.fill_preserve()?;
        set_rgb_alpha(cr, r.warning, tint_alpha);
        cr.fill()?;
        draw_liquid_glass_specular_rim(cr, cursor_x, by, bw, bh, radius, s, dark)?;

        rounded_rect(cr, cursor_x, by, bw, bh, radius);
        cr.set_line_width((1.25 * s).max(1.0));
        set_rgb_alpha(cr, r.warning, if dark { 0.94 } else { 0.82 });
        cr.stroke()?;

        set_rgb_alpha(cr, text_color, 1.0);
        cr.move_to(cursor_x + pad_x, by + pad_y);
        show_pango_layout(cr, &l);
        cursor_x += bw + gap;
    }

    if let Some((l, bw, bh)) = tag_layout {
        let by = top_y + (row_h - bh) * 0.5;
        let radius = pill_corner_radius(theme, bh, s);
        rounded_rect(cr, cursor_x, by, bw, bh, radius);
        set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.90, true));
        cr.fill()?;
        draw_liquid_glass_specular_rim(cr, cursor_x, by, bw, bh, radius, s, dark)?;

        rounded_rect(cr, cursor_x, by, bw, bh, radius);
        cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
        set_rgb_alpha(cr, r.hairline_strong, 0.72);
        cr.stroke()?;

        let dot_r = (2.8 * s).max(2.0);
        let dot_cx = cursor_x + pad_x + dot_r;
        let dot_cy = by + bh * 0.5;
        cr.arc(dot_cx, dot_cy, dot_r, 0.0, TAU);
        set_rgb_alpha(cr, r.accent, 0.92);
        cr.fill()?;

        let text_rgb = r
            .ink_secondary
            .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
        set_rgb_alpha(cr, text_rgb, 0.95);
        cr.move_to(dot_cx + dot_r + (6.0 * s).round(), by + pad_y);
        show_pango_layout(cr, &l);
    }

    Ok(())
}

/// Paint the frosted Now-Playing MPRIS pill and return exact physical-pixel hit boxes for
/// `Previous`, `PlayPause`, and `Next` controls.
#[allow(clippy::too_many_arguments)] // Cairo media pill takes explicit layout, theme, track, and hover args (10 > 7).
pub(super) fn draw_now_playing_pill(
    cr: &Context,
    center_x: f64,
    card_y: f64,
    viewport_w: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    sans_stack: &str,
    track: &NowPlayingSnapshot,
    hovered_btn: Option<MediaControlAction>,
) -> Result<MediaHitTargets, RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = { let v = theme_font_scale(theme); if v.is_finite() && v > 0.0 { v } else { 1.0 } };
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };

    let margin = (32.0 * s).round();
    let card_w = (392.0 * s).min((viewport_w - margin * 2.0).max(220.0 * s)).round();
    let card_h = (60.0 * s * fs.clamp(0.95, 1.15)).round();
    let card_x = (center_x - card_w * 0.5).round();
    let radius = capsule_corner_radius(theme, card_h, s);

    // Subtle elevation drop shadow matching the password capsule below.
    let sa = { let v = f64::from(theme.elevation.shadow_alpha); if v.is_finite() { v } else { 0.0 } };
    let shadow_alpha = if dark { (sa * 0.24).clamp(0.06, 0.13) } else { (sa * 0.11).clamp(0.02, 0.06) };
    rounded_rect(
        cr,
        card_x - 3.0 * s,
        card_y + 4.0 * s,
        card_w + 6.0 * s,
        card_h + 4.0 * s,
        radius + 3.0 * s,
    );
    set_rgb_alpha(cr, Rgb::BLACK, shadow_alpha);
    cr.fill()?;

    rounded_rect(cr, card_x, card_y, card_w, card_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.88, true));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, card_x, card_y, card_w, card_h, radius, s, dark)?;

    rounded_rect(cr, card_x, card_y, card_w, card_h, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(
        cr,
        if track.playing { r.accent } else { r.hairline_strong },
        if track.playing { 0.48 } else { 0.62 },
    );
    cr.stroke()?;

    // Left emblem box with crisp vector equalizer bars (zero missing font glyph risk).
    let pad_l = (14.0 * s).round();
    let pad_r = (12.0 * s).round();
    let art_sz = (34.0 * s).round();
    let art_x = card_x + pad_l;
    let art_y = (card_y + (card_h - art_sz) * 0.5).round();
    let art_r = control_corner_radius(theme, art_sz, s);
    rounded_rect(cr, art_x, art_y, art_sz, art_sz, art_r);
    set_rgb_alpha(
        cr,
        if track.playing {
            r.accent_container
        } else {
            r.surface_low
        },
        0.92,
    );
    cr.fill()?;
    rounded_rect(cr, art_x, art_y, art_sz, art_sz, art_r);
    cr.set_line_width((1.0 * s).max(1.0));
    set_rgb_alpha(
        cr,
        if track.playing { r.accent } else { r.hairline },
        if track.playing { 0.50 } else { 0.55 },
    );
    cr.stroke()?;

    let bar_fg = if track.playing {
        r.on_accent_container
            .enforce_contrast(pole, r.accent_container, WCAG_AA_NORMAL)
    } else {
        r.ink_muted
            .enforce_contrast(pole, r.surface_low, WCAG_AA_NORMAL)
    };
    let bar_w = (2.6 * s).max(2.0);
    let bar_gap = (3.0 * s).max(2.0);
    let bars_total_w = bar_w * 3.0 + bar_gap * 2.0;
    let bar_start_x = art_x + (art_sz - bars_total_w) * 0.5;
    let bar_bottom = art_y + art_sz * 0.72;
    let heights = if track.playing {
        [0.34, 0.50, 0.28]
    } else {
        [0.20, 0.24, 0.18]
    };
    set_rgb_alpha(cr, bar_fg, if track.playing { 0.95 } else { 0.72 });
    for (idx, h_frac) in heights.iter().enumerate() {
        let bx = bar_start_x + (idx as f64) * (bar_w + bar_gap);
        let bh = (art_sz * h_frac).max(4.0 * s);
        rounded_rect(cr, bx, bar_bottom - bh, bar_w, bh, bar_w * 0.5);
        cr.fill()?;
    }

    // Right transport button cluster (`Prev`, `PlayPause`, `Next`).
    let btn_sz = (28.0 * s).round();
    let btn_gap = (4.0 * s).round();
    let cluster_w = btn_sz * 3.0 + btn_gap * 2.0;
    let btn_y = (card_y + (card_h - btn_sz) * 0.5).round();
    let prev_x = (card_x + card_w - pad_r - cluster_w).round();
    let play_x = prev_x + btn_sz + btn_gap;
    let next_x = play_x + btn_sz + btn_gap;

    let targets = MediaHitTargets {
        card: HitRect::new(card_x, card_y, card_w, card_h),
        previous: HitRect::new(prev_x, btn_y, btn_sz, btn_sz),
        play_pause: HitRect::new(play_x, btn_y, btn_sz, btn_sz),
        next: HitRect::new(next_x, btn_y, btn_sz, btn_sz),
    };

    for (action, rect) in [
        (MediaControlAction::Previous, targets.previous),
        (MediaControlAction::PlayPause, targets.play_pause),
        (MediaControlAction::Next, targets.next),
    ] {
        let is_hover = hovered_btn == Some(action);
        let is_primary = action == MediaControlAction::PlayPause;
        let br = control_corner_radius(theme, rect.h, s);
        if is_hover || is_primary {
            rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, br);
            let fill = if is_hover {
                r.accent_container
            } else {
                r.surface_low
            };
            set_rgb_alpha(cr, fill, if is_hover { 0.94 } else { 0.72 });
            cr.fill()?;
            if is_hover {
                rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, br);
                cr.set_line_width((1.0 * s).max(1.0));
                set_rgb_alpha(cr, r.accent, 0.75);
                cr.stroke()?;
            }
        }

        let fg_base = if is_hover {
            r.on_accent_container
                .enforce_contrast(pole, r.accent_container, WCAG_AA_NORMAL)
        } else if is_primary {
            r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
        } else {
            r.ink_secondary
                .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
        };
        draw_media_control_icon(cr, action, track.playing, rect, s, fg_base)?;
    }

    // Center title + artist/status stack with hard pixel clamping to avoid overlapping buttons.
    let text_x = art_x + art_sz + (12.0 * s).round();
    let text_w = (prev_x - (10.0 * s).round() - text_x).max(40.0 * s);

    let title_str = track.display_title(locale);
    let title_layout = create_pango_layout(cr);
    let mut title_desc = FontDescription::new();
    title_desc.set_family(sans_stack);
    title_desc.set_weight(Weight::Semibold);
    title_desc.set_absolute_size((13.0 * s * fs).round() * f64::from(pango::SCALE));
    title_layout.set_font_description(Some(&title_desc));
    title_layout.set_width((text_w * f64::from(pango::SCALE)).round() as i32);
    title_layout.set_single_paragraph_mode(true);
    title_layout.set_ellipsize(pango::EllipsizeMode::End);
    title_layout.set_text(&title_str);

    let subtitle_str = track.display_subtitle(locale);
    let sub_layout = create_pango_layout(cr);
    let mut sub_desc = FontDescription::new();
    sub_desc.set_family(sans_stack);
    sub_desc.set_weight(Weight::Medium);
    sub_desc.set_absolute_size((11.0 * s * fs).round() * f64::from(pango::SCALE));
    sub_layout.set_font_description(Some(&sub_desc));
    sub_layout.set_width((text_w * f64::from(pango::SCALE)).round() as i32);
    sub_layout.set_single_paragraph_mode(true);
    sub_layout.set_ellipsize(pango::EllipsizeMode::End);
    sub_layout.set_text(&subtitle_str);

    let (_, th1) = title_layout.pixel_size();
    let (_, th2) = sub_layout.pixel_size();
    let line_gap = (2.0 * s).round();
    let text_block_h = f64::from(th1) + line_gap + f64::from(th2);
    let text_top = (card_y + (card_h - text_block_h) * 0.5).round();

    let title_rgb = r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, title_rgb, 0.98);
    cr.move_to(text_x, text_top);
    show_pango_layout(cr, &title_layout);

    let sub_rgb = r
        .ink_secondary
        .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, sub_rgb, 0.88);
    cr.move_to(text_x, text_top + f64::from(th1) + line_gap);
    show_pango_layout(cr, &sub_layout);

    Ok(targets)
}

pub(super) fn draw_media_control_icon(
    cr: &Context,
    action: MediaControlAction,
    playing: bool,
    rect: HitRect,
    s: f64,
    color: Rgb,
) -> Result<(), RenderError> {
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    set_rgb_alpha(cr, color, 0.95);

    match action {
        MediaControlAction::Previous => {
            let bar_w = (1.8 * s).max(1.5);
            let h = (8.5 * s).round();
            rounded_rect(cr, cx - 4.8 * s, cy - h * 0.5, bar_w, h, 0.8 * s);
            cr.fill()?;
            cr.new_sub_path();
            cr.move_to(cx - 2.4 * s, cy);
            cr.line_to(cx + 4.4 * s, cy - h * 0.5);
            cr.line_to(cx + 4.4 * s, cy + h * 0.5);
            cr.close_path();
            cr.fill()?;
        }
        MediaControlAction::PlayPause => {
            if playing {
                let bw = (2.6 * s).max(2.0);
                let bh = (9.5 * s).round();
                let gap = (2.8 * s).max(2.0);
                rounded_rect(cr, cx - gap * 0.5 - bw, cy - bh * 0.5, bw, bh, 0.9 * s);
                cr.fill()?;
                rounded_rect(cr, cx + gap * 0.5, cy - bh * 0.5, bw, bh, 0.9 * s);
                cr.fill()?;
            } else {
                let h = (10.0 * s).round();
                cr.new_sub_path();
                cr.move_to(cx - 3.6 * s, cy - h * 0.5);
                cr.line_to(cx + 5.0 * s, cy);
                cr.line_to(cx - 3.6 * s, cy + h * 0.5);
                cr.close_path();
                cr.fill()?;
            }
        }
        MediaControlAction::Next => {
            let bar_w = (1.8 * s).max(1.5);
            let h = (8.5 * s).round();
            cr.new_sub_path();
            cr.move_to(cx + 2.4 * s, cy);
            cr.line_to(cx - 4.4 * s, cy - h * 0.5);
            cr.line_to(cx - 4.4 * s, cy + h * 0.5);
            cr.close_path();
            cr.fill()?;
            rounded_rect(cr, cx + 4.8 * s - bar_w, cy - h * 0.5, bar_w, h, 0.8 * s);
            cr.fill()?;
        }
    }
    Ok(())
}

