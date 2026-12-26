//! Cairo renderers for the Domain 1 live miniature Desktop (wallpaper + Spatial Rail +
//! active window focus ring) and frosted Lock Screen preview surfaces.

use niridesk_design::{ResolvedTheme, Rgb};
use niridesk_ipc::{DockEdge, RailStyle};

use crate::runtime::ActiveThemeConfig;

use super::image_prep::DecodedPreviewImages;

fn set_rgb(cr: &cairo::Context, rgb: Rgb, alpha: f64) {
    cr.set_source_rgba(
        f64::from(rgb.r) / 255.0,
        f64::from(rgb.g) / 255.0,
        f64::from(rgb.b) / 255.0,
        alpha,
    );
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.max(0.0).min(w * 0.5).min(h * 0.5);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -90.0 * deg, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, 90.0 * deg);
    cr.arc(x + rad, y + h - rad, rad, 90.0 * deg, 180.0 * deg);
    cr.arc(x + rad, y + rad, rad, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

/// Paint either a decoded cover-fitted BGRA wallpaper image or a serene atmospheric theme gradient.
fn paint_backdrop(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    resolved: &ResolvedTheme,
    img: Option<(i32, i32, &[u8])>,
) {
    if let Some((iw, ih, bgra)) = img
        && iw > 0
        && ih > 0
        && let Ok(surf) = cairo::ImageSurface::create_for_data(
            bgra.to_vec(),
            cairo::Format::ARgb32,
            iw,
            ih,
            iw * 4,
        )
    {
        let sx = w / f64::from(iw);
        let sy = h / f64::from(ih);
        let scale = sx.max(sy);
        let dx = (w - f64::from(iw) * scale) * 0.5;
        let dy = (h - f64::from(ih) * scale) * 0.5;
        let _ = cr.save();
        cr.translate(dx, dy);
        cr.scale(scale, scale);
        let _ = cr.set_source_surface(&surf, 0.0, 0.0);
        let _ = cr.paint();
        let _ = cr.restore();
        return;
    }

    // Atmospheric twilight/daylight gradient derived from active theme roles.
    let r = &resolved.roles;
    let grad = cairo::LinearGradient::new(0.0, 0.0, w, h);
    let top = r.surface_sunken.mix(r.accent, if resolved.mode.is_dark() { 0.16 } else { 0.10 });
    let mid = r.background;
    let bot = r.surface_card.mix(r.secondary, if resolved.mode.is_dark() { 0.18 } else { 0.12 });
    grad.add_color_stop_rgba(
        0.0,
        f64::from(top.r) / 255.0,
        f64::from(top.g) / 255.0,
        f64::from(top.b) / 255.0,
        1.0,
    );
    grad.add_color_stop_rgba(
        0.55,
        f64::from(mid.r) / 255.0,
        f64::from(mid.g) / 255.0,
        f64::from(mid.b) / 255.0,
        1.0,
    );
    grad.add_color_stop_rgba(
        1.0,
        f64::from(bot.r) / 255.0,
        f64::from(bot.g) / 255.0,
        f64::from(bot.b) / 255.0,
        1.0,
    );
    let _ = cr.set_source(&grad);
    let _ = cr.paint();
}

/// Render the left miniature Desktop preview (Wallpaper + Spatial Rail + Active Window Frame).
pub(super) fn draw_desktop_preview(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    cfg: &ActiveThemeConfig,
    imgs: Option<&DecodedPreviewImages>,
) {
    if !w.is_finite() || !h.is_finite() || w <= 2.0 || h <= 2.0 {
        return;
    }
    let resolved = &cfg.resolved;
    let r = &resolved.roles;
    let frame_r = f64::from(resolved.geometry.card_radius_px).clamp(4.0, 12.0);

    let _ = cr.save();
    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, frame_r);
    cr.clip();

    paint_backdrop(
        cr,
        w,
        h,
        resolved,
        imgs.map(|i| (i.desktop_w, i.desktop_h, i.desktop_bgra.as_slice())),
    );

    // Subtle legibility scrim so miniature desktop elements stay crisp on bright wallpapers.
    cr.set_source_rgba(
        0.0,
        0.0,
        0.0,
        if resolved.mode.is_dark() { 0.14 } else { 0.05 },
    );
    let _ = cr.paint();

    // 1. Miniature Spatial Rail along the user's real `dock_edge` & `rail_style`.
    let rail_thick = 13.0_f64;
    let margin = 5.0_f64;
    let island_r = if cfg.rail_style == RailStyle::UnifiedSpine {
        0.0
    } else {
        (f64::from(resolved.geometry.island_radius_px) * 0.45).clamp(2.0, 6.5)
    };
    let rail_alpha = f64::from(
        cfg.opacity_override
            .unwrap_or(resolved.elevation.rail_opacity)
            .clamp(0.72, 0.98),
    );

    let (work_x, work_y, work_w, work_h) = match cfg.rail_edge {
        DockEdge::Top => {
            draw_mini_horizontal_rail(cr, 0.0, margin, w, rail_thick, margin, island_r, rail_alpha, cfg);
            (margin + 6.0, margin + rail_thick + 8.0, w - (margin + 6.0) * 2.0, h - rail_thick - margin * 2.0 - 14.0)
        }
        DockEdge::Bottom => {
            draw_mini_horizontal_rail(cr, 0.0, h - margin - rail_thick, w, rail_thick, margin, island_r, rail_alpha, cfg);
            (margin + 6.0, margin + 8.0, w - (margin + 6.0) * 2.0, h - rail_thick - margin * 2.0 - 14.0)
        }
        DockEdge::Left => {
            draw_mini_vertical_rail(cr, margin, 0.0, rail_thick, h, margin, island_r, rail_alpha, cfg);
            (margin + rail_thick + 8.0, margin + 8.0, w - rail_thick - margin * 2.0 - 14.0, h - (margin + 8.0) * 2.0)
        }
        DockEdge::Right => {
            draw_mini_vertical_rail(cr, w - margin - rail_thick, 0.0, rail_thick, h, margin, island_r, rail_alpha, cfg);
            (margin + 6.0, margin + 8.0, w - rail_thick - margin * 2.0 - 14.0, h - (margin + 8.0) * 2.0)
        }
    };

    // 2. Miniature Active Window showing surface hierarchy + active Niri Focus Ring
    if work_w > 48.0 && work_h > 42.0 {
        // Guard against `min > max` panic when the narrow/short preview canvas yields `work_w < 80`
        // or `work_h < 52`.
        let win_w = (work_w * 0.68).clamp(work_w.min(80.0), work_w);
        let win_h = (work_h * 0.84).clamp(work_h.min(52.0), work_h);
        let win_x = work_x + (work_w - win_w) * 0.5;
        let win_y = work_y + (work_h - win_h) * 0.5;
        let win_r = (f64::from(resolved.geometry.window_radius_px) * 0.55).clamp(2.0, 9.0);
        let win_alpha = f64::from(
            cfg.opacity_override
                .unwrap_or(resolved.elevation.studio_opacity)
                .clamp(0.75, 1.0),
        );

        // Soft drop shadow
        rounded_rect(cr, win_x, win_y + 2.5, win_w, win_h, win_r);
        cr.set_source_rgba(0.0, 0.0, 0.0, if resolved.mode.is_dark() { 0.34 } else { 0.16 });
        let _ = cr.fill();

        // Window body
        rounded_rect(cr, win_x, win_y, win_w, win_h, win_r);
        set_rgb(cr, r.background, win_alpha);
        let _ = cr.fill();

        // Mini sidebar + 2 content cards inside window
        let sb_w = (win_w * 0.28).clamp(24.0, 48.0);
        let _ = cr.save();
        rounded_rect(cr, win_x, win_y, win_w, win_h, win_r);
        cr.clip();
        set_rgb(cr, r.surface_low, win_alpha);
        cr.rectangle(win_x, win_y, sb_w, win_h);
        let _ = cr.fill();

        // Active sidebar pill
        rounded_rect(cr, win_x + 4.0, win_y + 12.0, sb_w - 8.0, 8.0, 3.0);
        set_rgb(cr, r.accent, 0.28);
        let _ = cr.fill();
        rounded_rect(cr, win_x + 6.0, win_y + 14.0, 4.0, 4.0, 1.5);
        set_rgb(cr, r.accent, 0.95);
        let _ = cr.fill();
        // Muted sidebar placeholders
        for idx in 0..3 {
            let py = win_y + 25.0 + f64::from(idx) * 10.0;
            if py + 5.0 < win_y + win_h - 4.0 {
                rounded_rect(cr, win_x + 6.0, py, sb_w - 14.0, 4.5, 2.0);
                set_rgb(cr, r.ink_muted, 0.38);
                let _ = cr.fill();
            }
        }

        // Content cards
        let cx = win_x + sb_w + 6.0;
        let cw = (win_w - sb_w - 12.0).max(20.0);
        let card1_h = (win_h * 0.42).max(16.0);
        rounded_rect(cr, cx, win_y + 10.0, cw, card1_h, (win_r * 0.65).max(2.0));
        set_rgb(cr, r.surface_card, 0.96);
        let _ = cr.fill();
        // Accent toggle pill inside card 1
        rounded_rect(cr, cx + cw - 16.0, win_y + 15.0, 11.0, 5.5, 2.75);
        set_rgb(cr, r.accent, 0.95);
        let _ = cr.fill();
        // Text line bars inside card 1
        rounded_rect(cr, cx + 6.0, win_y + 16.0, (cw * 0.48).max(10.0), 4.0, 2.0);
        set_rgb(cr, r.ink, 0.72);
        let _ = cr.fill();
        rounded_rect(cr, cx + 6.0, win_y + 24.0, (cw * 0.34).max(8.0), 3.0, 1.5);
        set_rgb(cr, r.ink_muted, 0.55);
        let _ = cr.fill();

        let card2_y = win_y + 10.0 + card1_h + 5.0;
        let card2_h = (win_y + win_h - card2_y - 6.0).max(0.0);
        if card2_h >= 12.0 {
            rounded_rect(cr, cx, card2_y, cw, card2_h, (win_r * 0.65).max(2.0));
            set_rgb(cr, r.surface_card, 0.92);
            let _ = cr.fill();
            rounded_rect(cr, cx + 6.0, card2_y + 6.0, (cw * 0.40).max(8.0), 3.5, 1.5);
            set_rgb(cr, r.secondary, 0.80);
            let _ = cr.fill();
        }
        let _ = cr.restore();

        // Niri active focus ring (honors Optical Neutral Frost Ring toggle)
        rounded_rect(cr, win_x, win_y, win_w, win_h, win_r);
        if cfg.effective_optical_frost_ring() {
            if resolved.mode.is_dark() {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.58);
            } else {
                cr.set_source_rgba(0.06, 0.12, 0.14, 0.48);
            }
        } else {
            set_rgb(cr, r.accent, 0.92);
        }
        cr.set_line_width(1.5);
        let _ = cr.stroke();
    }

    let _ = cr.restore();

    // Outer subtle pane frame hairline
    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, frame_r);
    set_rgb(cr, r.ink, if resolved.mode.is_dark() { 0.14 } else { 0.12 });
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

// Two local call sites (Top + Bottom edges); direct Cairo draw signature taking 9 geometry/style arguments.
#[allow(clippy::too_many_arguments)]
fn draw_mini_horizontal_rail(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    margin: f64,
    r: f64,
    alpha: f64,
    cfg: &ActiveThemeConfig,
) {
    let roles = &cfg.resolved.roles;
    if cfg.rail_style == RailStyle::UnifiedSpine {
        let spine_y = match cfg.rail_edge {
            DockEdge::Top => 0.0,
            DockEdge::Bottom => y + margin,
            DockEdge::Left | DockEdge::Right => return,
        };
        set_rgb(cr, roles.surface_card, alpha);
        cr.rectangle(x, spine_y, w, h);
        let _ = cr.fill();
        // Active workspace accent pill
        rounded_rect(cr, x + 8.0, spine_y + 3.0, 16.0, h - 6.0, 3.0);
        set_rgb(cr, roles.accent, 0.92);
        let _ = cr.fill();
        return;
    }

    // FloatingIslands: left workspaces, center clock pill, right status pill
    let left_w = (w * 0.24).clamp(32.0, 64.0);
    let center_w = (w * 0.22).clamp(34.0, 62.0);
    let right_w = (w * 0.28).clamp(38.0, 74.0);

    rounded_rect(cr, x + margin, y, left_w, h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    // Active workspace pill inside left island
    rounded_rect(cr, x + margin + 4.0, y + 3.0, 12.0, h - 6.0, (r * 0.5).max(1.5));
    set_rgb(cr, roles.accent, 0.92);
    let _ = cr.fill();

    let cx = x + (w - center_w) * 0.5;
    rounded_rect(cr, cx, y, center_w, h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    rounded_rect(cr, cx + 8.0, y + 4.5, (center_w - 16.0).max(8.0), 4.0, 2.0);
    set_rgb(cr, roles.ink, 0.72);
    let _ = cr.fill();

    let rx = x + w - margin - right_w;
    rounded_rect(cr, rx, y, right_w, h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    rounded_rect(cr, rx + right_w - 12.0, y + 3.5, 6.0, 6.0, 3.0);
    set_rgb(cr, roles.secondary, 0.85);
    let _ = cr.fill();
}

// Two local call sites (Left + Right edges); direct Cairo draw signature taking 9 geometry/style arguments.
#[allow(clippy::too_many_arguments)]
fn draw_mini_vertical_rail(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    margin: f64,
    r: f64,
    alpha: f64,
    cfg: &ActiveThemeConfig,
) {
    let roles = &cfg.resolved.roles;
    if cfg.rail_style == RailStyle::UnifiedSpine {
        let spine_x = match cfg.rail_edge {
            DockEdge::Left => 0.0,
            DockEdge::Right => x + margin,
            DockEdge::Top | DockEdge::Bottom => return,
        };
        set_rgb(cr, roles.surface_card, alpha);
        cr.rectangle(spine_x, y, w, h);
        let _ = cr.fill();
        rounded_rect(cr, spine_x + 3.0, y + 8.0, w - 6.0, 14.0, 3.0);
        set_rgb(cr, roles.accent, 0.92);
        let _ = cr.fill();
        return;
    }

    let top_h = (h * 0.28).clamp(26.0, 52.0);
    let mid_h = (h * 0.24).clamp(22.0, 44.0);
    let bot_h = (h * 0.28).clamp(26.0, 52.0);

    rounded_rect(cr, x, y + margin, w, top_h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    rounded_rect(cr, x + 3.0, y + margin + 4.0, w - 6.0, 10.0, (r * 0.5).max(1.5));
    set_rgb(cr, roles.accent, 0.92);
    let _ = cr.fill();

    let my = y + (h - mid_h) * 0.5;
    rounded_rect(cr, x, my, w, mid_h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();

    let by = y + h - margin - bot_h;
    rounded_rect(cr, x, by, w, bot_h, r);
    set_rgb(cr, roles.surface_card, alpha);
    let _ = cr.fill();
    rounded_rect(cr, x + 3.5, by + bot_h - 10.0, 6.0, 6.0, 3.0);
    set_rgb(cr, roles.secondary, 0.85);
    let _ = cr.fill();
}

/// Render the right miniature frosted Lock Screen preview.
pub(super) fn draw_lock_preview(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    cfg: &ActiveThemeConfig,
    imgs: Option<&DecodedPreviewImages>,
) {
    if !w.is_finite() || !h.is_finite() || w <= 2.0 || h <= 2.0 {
        return;
    }
    let resolved = &cfg.resolved;
    let r = &resolved.roles;
    let frame_r = f64::from(resolved.geometry.card_radius_px).clamp(4.0, 12.0);

    let _ = cr.save();
    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, frame_r);
    cr.clip();

    paint_backdrop(
        cr,
        w,
        h,
        resolved,
        imgs.map(|i| (i.lock_w, i.lock_h, i.lock_bgra.as_slice())),
    );

    // Frosted lockscreen veil matching `niridesk-lock` legibility scrim
    set_rgb(
        cr,
        r.surface_sunken,
        if resolved.mode.is_dark() { 0.44 } else { 0.28 },
    );
    let _ = cr.paint();

    // Subtle accent radial glow behind the lock clock
    let glow = cairo::RadialGradient::new(w * 0.5, h * 0.42, 4.0, w * 0.5, h * 0.42, w.max(h) * 0.55);
    glow.add_color_stop_rgba(
        0.0,
        f64::from(r.accent.r) / 255.0,
        f64::from(r.accent.g) / 255.0,
        f64::from(r.accent.b) / 255.0,
        if resolved.mode.is_dark() { 0.16 } else { 0.12 },
    );
    glow.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 0.0);
    let _ = cr.set_source(&glow);
    let _ = cr.paint();

    let _ = cr.restore();

    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, frame_r);
    set_rgb(cr, r.ink, if resolved.mode.is_dark() { 0.14 } else { 0.12 });
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}
