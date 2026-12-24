//! Pure Cairo drawing helpers for structural geometry archetype diagrams and theme preset
//! swatch strips inside Domain 1 Sub-tab 1 (`themes_presets`).
//!
//! - **Owns**: [`draw_palette_strip`], [`draw_archetype_diagram`], `set_rgb`, `rounded_rect`, and
//!   `chamfer_rect`.
//! - **Does NOT own**: GTK card assembly (`archetypes_card.rs`, `presets_card.rs`) or theme state.
//! - **Safety boundaries**: Pure deterministic Cairo path commands with finite clamped radii.

use niridesk_design::{CornerProfile, ResolvedTheme, Rgb};

fn set_rgb(cr: &cairo::Context, rgb: &Rgb, alpha: f64) {
    cr.set_source_rgba(
        f64::from(rgb.r) / 255.0,
        f64::from(rgb.g) / 255.0,
        f64::from(rgb.b) / 255.0,
        alpha,
    );
}

pub(super) fn draw_palette_strip(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    theme: &ResolvedTheme,
) {
    let r = &theme.roles;
    let w = width.max(64.0);
    let h = height.max(24.0);
    let rad = f64::from(theme.geometry.control_radius_px.clamp(2, 8));

    rounded_rect(cr, 0.5, 0.5, w - 1.0, h - 1.0, rad);
    set_rgb(cr, &r.surface_sunken, 1.0);
    let _ = cr.fill_preserve();
    set_rgb(cr, &r.hairline_strong, 0.85);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let rail_w = (w * 0.19).clamp(16.0, 26.0);
    rounded_rect(cr, 3.0, 3.0, rail_w, h - 6.0, (rad - 1.5).max(1.5));
    set_rgb(cr, &r.surface_low, 1.0);
    let _ = cr.fill();

    rounded_rect(cr, 6.0, 7.0, (rail_w - 6.0).max(6.0), 4.0, 2.0);
    set_rgb(cr, &r.accent, 1.0);
    let _ = cr.fill();

    let card_x = rail_w + 6.0;
    let card_w = (w - card_x - 3.0).max(24.0);
    rounded_rect(cr, card_x, 3.0, card_w, h - 6.0, (rad - 1.5).max(1.5));
    set_rgb(cr, &r.surface_card, 1.0);
    let _ = cr.fill();

    let spine_w = f64::from(theme.geometry.accent_spine_px.max(2));
    rounded_rect(cr, card_x, 5.0, spine_w, h - 10.0, 1.0);
    set_rgb(cr, &r.accent, 0.95);
    let _ = cr.fill();

    let text_x = card_x + spine_w + 5.0;
    let bar_max_w = (card_w - spine_w - 10.0).max(12.0);
    rounded_rect(cr, text_x, 7.5, bar_max_w * 0.56, 3.5, 1.5);
    set_rgb(cr, &r.ink, 0.92);
    let _ = cr.fill();
    rounded_rect(cr, text_x, 14.0, bar_max_w * 0.78, 2.5, 1.2);
    set_rgb(cr, &r.ink_muted, 0.75);
    let _ = cr.fill();

    let chip_y = (h - 11.0).max(18.0);
    let chip_w = (bar_max_w * 0.24).clamp(10.0, 22.0);
    for (idx, col) in [&r.accent, &r.secondary, &r.success].into_iter().enumerate() {
        let cx = text_x + (idx as f64) * (chip_w + 4.0);
        if cx + chip_w <= w - 5.0 {
            rounded_rect(cr, cx, chip_y, chip_w, 5.5, 2.5);
            set_rgb(cr, col, 1.0);
            let _ = cr.fill();
        }
    }
}

pub(super) fn draw_archetype_diagram(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    profile: CornerProfile,
    accent: &Rgb,
    secondary: &Rgb,
    dark: bool,
) {
    let bg = if dark {
        (0.05, 0.08, 0.11)
    } else {
        (0.92, 0.95, 0.97)
    };
    let surf = if dark {
        (0.11, 0.16, 0.21)
    } else {
        (1.0, 1.0, 1.0)
    };
    let line_alpha = if dark { 0.28 } else { 0.24 };

    cr.set_source_rgba(bg.0, bg.1, bg.2, 1.0);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    cr.set_source_rgba(0.5, 0.6, 0.7, 0.10);
    cr.set_line_width(1.0);
    let mut gx = 16.0;
    while gx < w {
        cr.move_to(gx, 0.0);
        cr.line_to(gx, h);
        gx += 16.0;
    }
    let _ = cr.stroke();

    match profile {
        CornerProfile::ArchitecturalCrisp => {
            cr.set_source_rgba(surf.0, surf.1, surf.2, 0.98);
            cr.rectangle(0.0, 0.0, 26.0, h);
            let _ = cr.fill();

            set_rgb(cr, accent, 1.0);
            cr.rectangle(0.0, 18.0, 3.0, 24.0);
            let _ = cr.fill();
            cr.rectangle(25.0, 0.0, 1.0, h);
            let _ = cr.fill();

            let col_w = (w - 26.0 - 24.0) / 2.0;
            for idx in 0..2 {
                let cx = 34.0 + (idx as f64) * (col_w + 8.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.95);
                rounded_rect(cr, cx, 8.0, col_w, h - 16.0, 4.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, accent, 0.9);
                    cr.set_line_width(1.5);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
        CornerProfile::SoftTactile => {
            cr.set_source_rgba(surf.0, surf.1, surf.2, 0.96);
            rounded_rect(cr, 6.0, 6.0, 28.0, h - 12.0, 10.0);
            let _ = cr.fill_preserve();
            set_rgb(cr, accent, 0.65);
            cr.set_line_width(1.2);
            let _ = cr.stroke();

            set_rgb(cr, accent, 0.90);
            rounded_rect(cr, 11.0, 18.0, 18.0, 24.0, 9.0);
            let _ = cr.fill();

            let col_w = (w - 42.0 - 26.0) / 2.0;
            for idx in 0..2 {
                let cx = 44.0 + (idx as f64) * (col_w + 10.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.94);
                rounded_rect(cr, cx, 10.0, col_w, h - 20.0, 11.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, secondary, 0.85);
                    cr.set_line_width(1.8);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
        CornerProfile::TechnicalChamfer => {
            cr.set_source_rgba(surf.0, surf.1, surf.2, 1.0);
            cr.rectangle(0.0, 0.0, 22.0, h);
            let _ = cr.fill();

            set_rgb(cr, accent, 1.0);
            cr.rectangle(0.0, 14.0, 4.0, 28.0);
            let _ = cr.fill();
            set_rgb(cr, secondary, 0.85);
            cr.rectangle(21.0, 0.0, 1.5, h);
            let _ = cr.fill();

            let col_w = (w - 22.0 - 18.0) / 2.0;
            for idx in 0..2 {
                let cx = 28.0 + (idx as f64) * (col_w + 6.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.98);
                chamfer_rect(cr, cx, 6.0, col_w, h - 12.0, 6.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, accent, 0.95);
                    cr.set_line_width(1.5);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha + 0.12);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
    }
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -90.0 * deg, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, 90.0 * deg);
    cr.arc(x + rad, y + h - rad, rad, 90.0 * deg, 180.0 * deg);
    cr.arc(x + rad, y + rad, rad, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

fn chamfer_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, cut: f64) {
    let c = cut.min(w * 0.35).min(h * 0.35);
    cr.new_sub_path();
    cr.move_to(x + c, y);
    cr.line_to(x + w - c, y);
    cr.line_to(x + w, y + c);
    cr.line_to(x + w, y + h - c);
    cr.line_to(x + w - c, y + h);
    cr.line_to(x + c, y + h);
    cr.line_to(x, y + h - c);
    cr.line_to(x, y + c);
    cr.close_path();
}
