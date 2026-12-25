//! Selection resize handle rendering honoring the active `niridesk_design::CornerProfile`
//! (`SoftTactile`, `ArchitecturalCrisp`, and `TechnicalChamfer`).
//!
//! Does NOT perform handle hit-testing or drag resizing (`pointer_kbd/`).

use std::f64::consts::PI;

use cairo::Context;
use niridesk_design::CornerProfile;

use crate::annotations::Rgba;
use crate::error::CaptureError;
use crate::niri_snap::RectF;

/// Render selection resize handles honoring the active [`CornerProfile`]:
/// - `SoftTactile`: smooth circular tactile handles with contrasting halo ring.
/// - `ArchitecturalCrisp`: crisp architectural corner L-brackets + sharp `6x6` square anchors.
/// - `TechnicalChamfer`: precision CAD right-angle brackets + compact `5x5` square vertices.
pub(in crate::overlay) fn draw_corner_handles(
    cr: &Context,
    rect: RectF,
    accent: Rgba,
    corner_profile: CornerProfile,
    is_dark: bool,
) -> Result<(), CaptureError> {
    if !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
        || rect.width < 0.0
        || rect.height < 0.0
    {
        return Ok(());
    }
    let (ar, ag, ab, _) = accent.to_cairo();
    let (hr, hg, hb, ha) = if is_dark {
        (1.0, 1.0, 1.0, 0.94)
    } else {
        (0.08, 0.11, 0.15, 0.82)
    };
    let corners = [
        (rect.x, rect.y, 1.0_f64, 1.0_f64),
        (rect.right(), rect.y, -1.0_f64, 1.0_f64),
        (rect.x, rect.bottom(), 1.0_f64, -1.0_f64),
        (rect.right(), rect.bottom(), -1.0_f64, -1.0_f64),
    ];

    match corner_profile {
        CornerProfile::SoftTactile => {
            for (cx, cy, _, _) in corners {
                cr.arc(cx, cy, 4.5, 0.0, 2.0 * PI);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.5);
                cr.stroke()?;
            }
        }
        CornerProfile::ArchitecturalCrisp => {
            let arm = 10.0_f64
                .min((rect.width * 0.25).min(rect.height * 0.25))
                .max(4.0);
            let sq = 6.0;
            let half = sq * 0.5;
            cr.set_line_cap(cairo::LineCap::Square);
            cr.set_line_join(cairo::LineJoin::Miter);
            for (cx, cy, dx, dy) in corners {
                // Crisp outer L-bracket extending along both edges of the selection corner.
                cr.move_to(cx, cy + dy * arm);
                cr.line_to(cx, cy);
                cr.line_to(cx + dx * arm, cy);
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(3.2);
                cr.stroke_preserve()?;
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.set_line_width(1.8);
                cr.stroke()?;

                // Sharp square precision anchor vertex.
                cr.rectangle(cx - half, cy - half, sq, sq);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.2);
                cr.stroke()?;
            }
        }
        CornerProfile::TechnicalChamfer => {
            let arm = 12.0_f64
                .min((rect.width * 0.28).min(rect.height * 0.28))
                .max(5.0);
            let sq = 5.0;
            let half = sq * 0.5;
            cr.set_line_cap(cairo::LineCap::Butt);
            cr.set_line_join(cairo::LineJoin::Bevel);
            for (cx, cy, dx, dy) in corners {
                // Sharp telemetry bracket offset 1px outward for zero-blur CAD alignment.
                let ox = cx - dx * 1.0;
                let oy = cy - dy * 1.0;
                cr.move_to(ox, oy + dy * arm);
                cr.line_to(ox, oy);
                cr.line_to(ox + dx * arm, oy);
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(3.4);
                cr.stroke_preserve()?;
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.set_line_width(2.0);
                cr.stroke()?;

                // Compact registration square at the exact selection vertex.
                cr.rectangle(cx - half, cy - half, sq, sq);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.0);
                cr.stroke()?;
            }
        }
    }
    Ok(())
}
