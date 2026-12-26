//! Pure geometry, exclusive-zone calculation, squircle blur-region scanlines, and hit-testing.
//!
//! # Key Phase 2 Invariants
//! - **`exclusive_zone` excludes `shadow_pad_px`**: `exclusive_zone = rail_width_px + margin_px`
//!   so transparent outer shadows never push tiled windows inward.
//! - **Exact Squircle `wl_region` blur masks**: [`StageSurfaceGeometry::build_squircle_blur_rects`]
//!   emits stepped horizontal scanline rectangles approximating `|dx/r|^p + |dy/r|^p <= 1` so
//!   `ext_background_effect_surface_v1::set_blur_region` exhibits zero rectangular blur "ears"
//!   outside rounded corners and zero blur inside transparent inter-pill gaps.
//! - **Input pass-through**: [`StageSurfaceGeometry::build_input_rects`] contains strictly the
//!   disjoint pill rectangles; clicks in gaps or shadow padding pass through untouched.
//!
//! # Non-Responsibilities
//! - Does NOT call Wayland `wl_region` APIs directly or perform rendering.

use crate::cli::StageEdge;

/// Axis-aligned integer rectangle in surface-local logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IntRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl IntRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }

    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// Half-open containment test matching compositor input-region semantics.
    pub fn contains(self, px: f64, py: f64) -> bool {
        if self.is_empty() || !px.is_finite() || !py.is_finite() {
            return false;
        }
        px >= f64::from(self.x)
            && px < f64::from(self.right())
            && py >= f64::from(self.y)
            && py < f64::from(self.bottom())
    }

    /// Return `true` if two non-empty rectangles share positive interior area.
    pub const fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

/// One rounded optical pill rendered inside the Stage rail surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StagePillSpec {
    pub id: &'static str,
    pub rect: IntRect,
    pub radius_px: f32,
}

/// Classification of a surface-local pointer coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerHitResult {
    Pill(usize),
    TransparentGap,
    ShadowPad,
    Outside,
}

/// Computed layer-surface geometry for the 3-pill optical rail across any screen edge.
#[derive(Debug, Clone, PartialEq)]
pub struct StageSurfaceGeometry {
    pub edge: StageEdge,
    pub surface_width: i32,
    pub surface_height: i32,
    pub rail_width_px: i32,
    pub margin_px: i32,
    pub shadow_pad_px: i32,
    /// Strictly `rail_width_px + margin_px` (excludes `shadow_pad_px`).
    pub exclusive_zone: i32,
    pub pills: Vec<StagePillSpec>,
}

/// Minimum transparent gap separating adjacent pills so blur and input regions stay disjoint.
const PILL_GAP_PX: i32 = 12;

/// Compute the 3-pill optical rail surface geometry for the given edge and logical output size.
///
/// `morph_progress` in `0.0..=1.0` smoothly expands the middle (`center`) pill while keeping all
/// pills inside the inner rail track with clean transparent gaps.
pub fn compute_rail_layout(
    edge: StageEdge,
    output_logical_w: i32,
    output_logical_h: i32,
    rail_width_px: i32,
    margin_px: i32,
    shadow_pad_px: i32,
    morph_progress: f32,
) -> StageSurfaceGeometry {
    let rail_w = rail_width_px.max(16);
    let margin = margin_px.max(0);
    let shadow_pad = shadow_pad_px.max(0);
    let morph = if morph_progress.is_finite() {
        morph_progress.clamp(0.0, 1.0)
    } else {
        0.0
    };

    // Exclusive zone reserves strictly the physical rail body + outer margin, never the shadow.
    let exclusive_zone = rail_w + margin;
    let thickness = exclusive_zone + shadow_pad;

    let major_span = if edge.is_vertical() {
        output_logical_h.max(240)
    } else {
        output_logical_w.max(320)
    };

    let (surface_width, surface_height) = if edge.is_vertical() {
        (thickness, major_span)
    } else {
        (major_span, thickness)
    };

    // Cross-axis offset places the pill flush against the anchored screen edge + `margin`,
    // pushing `shadow_pad` strictly toward the interior of the desktop.
    let cross_origin = match edge {
        StageEdge::Left | StageEdge::Top => margin,
        StageEdge::Right => surface_width - margin - rail_w,
        StageEdge::Bottom => surface_height - margin - rail_w,
    };

    let end_pad = margin.max(12);
    let usable_major = (major_span - 2 * end_pad).max(160);

    // Compact corner pills + morphing center pill (workspace/status/tray).
    let top_len = ((usable_major as f32 * 0.19).round() as i32).clamp(64, 180);
    let bottom_len = ((usable_major as f32 * 0.19).round() as i32).clamp(64, 180);
    let max_center = (usable_major - top_len - bottom_len - 2 * PILL_GAP_PX).max(64);
    let base_center =
        ((usable_major as f32 * 0.30).round() as i32).clamp(72.min(max_center), max_center);
    let center_len =
        base_center + ((max_center - base_center) as f32 * morph).round() as i32;

    let start_pos = end_pad;
    let bottom_pos = major_span - end_pad - bottom_len;
    let center_pos = (major_span - center_len) / 2;

    // Guarantee clean disjoint gaps even on very short displays.
    let safe_center_pos = center_pos
        .max(start_pos + top_len + PILL_GAP_PX)
        .min(bottom_pos - PILL_GAP_PX - center_len);
    let actual_center_len = (bottom_pos - PILL_GAP_PX - safe_center_pos)
        .min(center_len)
        .max(32);

    let radius = (rail_w as f32 * 0.38).clamp(8.0, 22.0);
    let make_rect = |major: i32, len: i32| {
        if edge.is_vertical() {
            IntRect::new(cross_origin, major, rail_w, len)
        } else {
            IntRect::new(major, cross_origin, len, rail_w)
        }
    };

    let pills = vec![
        StagePillSpec {
            id: "leading",
            rect: make_rect(start_pos, top_len),
            radius_px: radius,
        },
        StagePillSpec {
            id: "center",
            rect: make_rect(safe_center_pos, actual_center_len),
            radius_px: radius,
        },
        StagePillSpec {
            id: "trailing",
            rect: make_rect(bottom_pos, bottom_len),
            radius_px: radius,
        },
    ];

    StageSurfaceGeometry {
        edge,
        surface_width,
        surface_height,
        rail_width_px: rail_w,
        margin_px: margin,
        shadow_pad_px: shadow_pad,
        exclusive_zone,
        pills,
    }
}

impl StageSurfaceGeometry {
    /// Emit stepped horizontal scanline `wl_region` rectangles approximating each pill's squircle
    /// contour (`|dx/r|^p + |dy/r|^p <= 1`) so compositor blur has zero rectangular corner "ears"
    /// and zero blur bleed inside transparent inter-pill gaps.
    pub fn build_squircle_blur_rects(&self, squircle_p: f32) -> Vec<IntRect> {
        let p = if squircle_p.is_finite() {
            squircle_p.clamp(2.0, 8.0)
        } else {
            4.0
        };
        let mut rects = Vec::new();
        for pill in &self.pills {
            append_squircle_scanlines(&mut rects, pill.rect, pill.radius_px, p);
        }
        rects
    }

    /// Return strictly the pill rectangles for `wl_surface::set_input_region`.
    /// Transparent gaps and the outer shadow pad are omitted so pointer events pass through.
    pub fn build_input_rects(&self) -> Vec<IntRect> {
        self.pills.iter().map(|pill| pill.rect).collect()
    }

    /// Classify a surface-local logical coordinate into pill hit, gap, shadow pad, or outside.
    pub fn hit_test(&self, x: f64, y: f64) -> PointerHitResult {
        if !x.is_finite()
            || !y.is_finite()
            || x < 0.0
            || y < 0.0
            || x >= f64::from(self.surface_width)
            || y >= f64::from(self.surface_height)
        {
            return PointerHitResult::Outside;
        }

        for (idx, pill) in self.pills.iter().enumerate() {
            if pill.rect.contains(x, y) {
                return PointerHitResult::Pill(idx);
            }
        }

        let inner_track = match self.edge {
            StageEdge::Left => IntRect::new(self.margin_px, 0, self.rail_width_px, self.surface_height),
            StageEdge::Right => IntRect::new(
                self.surface_width - self.margin_px - self.rail_width_px,
                0,
                self.rail_width_px,
                self.surface_height,
            ),
            StageEdge::Top => IntRect::new(0, self.margin_px, self.surface_width, self.rail_width_px),
            StageEdge::Bottom => IntRect::new(
                0,
                self.surface_height - self.margin_px - self.rail_width_px,
                self.surface_width,
                self.rail_width_px,
            ),
        };

        if inner_track.contains(x, y) {
            PointerHitResult::TransparentGap
        } else {
            PointerHitResult::ShadowPad
        }
    }
}

/// Decompose a rounded squircle rectangle into non-overlapping horizontal scanline rects.
///
/// Adjacent rows with identical horizontal inset are coalesced into a single taller rect to keep
/// `wl_region` protocol traffic minimal while preserving crisp 1 px corner accuracy.
fn append_squircle_scanlines(out: &mut Vec<IntRect>, rect: IntRect, radius_px: f32, p: f32) {
    if rect.is_empty() {
        return;
    }
    let max_r = (rect.width.min(rect.height) as f32 * 0.5).floor().max(0.0);
    let r = if radius_px.is_finite() {
        radius_px.clamp(0.0, max_r).floor() as i32
    } else {
        0
    };
    if r <= 1 {
        out.push(rect);
        return;
    }

    let rf = r as f32;
    let inv_p = 1.0 / p;
    let corner_inset = |row_from_edge: i32| -> i32 {
        // Sample at the row's center (`+ 0.5`) so inset stays strictly inside the rounded curve.
        let dy = ((r - row_from_edge) as f32 - 0.5).clamp(0.0, rf);
        let t = (dy / rf).clamp(0.0, 1.0);
        let dx_norm = (1.0 - t.powf(p)).max(0.0).powf(inv_p);
        let inset = (rf * (1.0 - dx_norm)).ceil() as i32;
        inset.clamp(0, (rect.width / 2).saturating_sub(1).max(0))
    };

    // Emit top rounded cap with run-length coalescing.
    emit_coalesced_band(out, rect.x, rect.y, rect.width, r, corner_inset);

    // Emit straight middle body as a single rectangle.
    let mid_h = rect.height - 2 * r;
    if mid_h > 0 {
        out.push(IntRect::new(rect.x, rect.y + r, rect.width, mid_h));
    }

    // Emit bottom rounded cap mirrored vertically.
    emit_coalesced_band(out, rect.x, rect.bottom() - r, rect.width, r, |i| {
        corner_inset(r - 1 - i)
    });
}

fn emit_coalesced_band<F>(
    out: &mut Vec<IntRect>,
    base_x: i32,
    base_y: i32,
    full_w: i32,
    rows: i32,
    inset_at: F,
) where
    F: Fn(i32) -> i32,
{
    if rows <= 0 {
        return;
    }
    let mut run_start = 0;
    let mut run_inset = inset_at(0);
    for row in 1..rows {
        let inset = inset_at(row);
        if inset != run_inset {
            let w = full_w - 2 * run_inset;
            if w > 0 {
                out.push(IntRect::new(base_x + run_inset, base_y + run_start, w, row - run_start));
            }
            run_start = row;
            run_inset = inset;
        }
    }
    let w = full_w - 2 * run_inset;
    if w > 0 {
        out.push(IntRect::new(base_x + run_inset, base_y + run_start, w, rows - run_start));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_zone_strictly_excludes_shadow_pad_across_all_edges() {
        for edge in StageEdge::ALL {
            let geom = compute_rail_layout(edge, 1920, 1080, 52, 4, 16, 0.0);
            assert_eq!(geom.exclusive_zone, 56);
            assert_ne!(geom.exclusive_zone, 52 + 4 + 16);
            if edge.is_vertical() {
                assert_eq!(geom.surface_width, 72);
                assert_eq!(geom.surface_height, 1080);
            } else {
                assert_eq!(geom.surface_width, 1920);
                assert_eq!(geom.surface_height, 72);
            }
            assert_eq!(geom.pills.len(), 3);
        }
    }

    #[test]
    fn squircle_blur_rects_trim_corner_ears_and_skip_gaps() {
        let geom = compute_rail_layout(StageEdge::Left, 1920, 1080, 52, 4, 16, 0.25);
        let blur_rects = geom.build_squircle_blur_rects(4.0);
        assert!(blur_rects.len() > geom.pills.len());

        // Top scanline of first pill must be strictly narrower than full pill body width.
        let first_pill = geom.pills[0];
        let top_scan = blur_rects
            .iter()
            .find(|r| r.y == first_pill.rect.y)
            .expect("top scanline present");
        assert!(
            top_scan.width < first_pill.rect.width,
            "expected corner ear trimmed: top_w={} body_w={}",
            top_scan.width,
            first_pill.rect.width
        );
        assert!(top_scan.x > first_pill.rect.x);

        // No blur rect may overlap the transparent gap between pills 0 and 1, or 1 and 2.
        for pair in geom.pills.windows(2) {
            let gap = IntRect::new(
                pair[0].rect.x,
                pair[0].rect.bottom(),
                pair[0].rect.width,
                pair[1].rect.y - pair[0].rect.bottom(),
            );
            assert!(!gap.is_empty());
            for br in &blur_rects {
                assert!(
                    !br.intersects(gap),
                    "blur rect {br:?} leaked into transparent gap {gap:?}"
                );
            }
        }
    }

    #[test]
    fn hit_test_distinguishes_pills_gaps_shadow_pad_and_outside() {
        for edge in StageEdge::ALL {
            let geom = compute_rail_layout(edge, 1920, 1080, 52, 4, 16, 0.0);
            for (idx, pill) in geom.pills.iter().enumerate() {
                let cx = f64::from(pill.rect.x) + f64::from(pill.rect.width) * 0.5;
                let cy = f64::from(pill.rect.y) + f64::from(pill.rect.height) * 0.5;
                assert_eq!(geom.hit_test(cx, cy), PointerHitResult::Pill(idx));
            }

            // Midpoint of gap between pill 0 and pill 1.
            let p0 = geom.pills[0].rect;
            let p1 = geom.pills[1].rect;
            let (gap_x, gap_y) = if edge.is_vertical() {
                (
                    f64::from(p0.x) + f64::from(p0.width) * 0.5,
                    f64::from(p0.bottom() + p1.y) * 0.5,
                )
            } else {
                (
                    f64::from(p0.right() + p1.x) * 0.5,
                    f64::from(p0.y) + f64::from(p0.height) * 0.5,
                )
            };
            assert_eq!(
                geom.hit_test(gap_x, gap_y),
                PointerHitResult::TransparentGap,
                "edge={edge:?}"
            );

            // Point inside the transparent interior shadow pad.
            let (pad_x, pad_y) = match edge {
                StageEdge::Left => (f64::from(geom.surface_width - 4), 200.0),
                StageEdge::Right => (4.0, 200.0),
                StageEdge::Top => (200.0, f64::from(geom.surface_height - 4)),
                StageEdge::Bottom => (200.0, 4.0),
            };
            assert_eq!(
                geom.hit_test(pad_x, pad_y),
                PointerHitResult::ShadowPad,
                "edge={edge:?}"
            );

            // Outside bounds.
            assert_eq!(geom.hit_test(-1.0, 10.0), PointerHitResult::Outside);
            assert_eq!(
                geom.hit_test(f64::from(geom.surface_width) + 1.0, 10.0),
                PointerHitResult::Outside
            );

            // Input region contains strictly the 3 pills.
            let input = geom.build_input_rects();
            assert_eq!(input.len(), 3);
            assert!(!input.iter().any(|r| r.contains(gap_x, gap_y)));
            assert!(!input.iter().any(|r| r.contains(pad_x, pad_y)));
        }
    }

    #[test]
    fn morph_progress_expands_center_pill_without_overlap() {
        let rest = compute_rail_layout(StageEdge::Left, 1920, 1080, 52, 4, 16, 0.0);
        let morphed = compute_rail_layout(StageEdge::Left, 1920, 1080, 52, 4, 16, 1.0);
        assert!(morphed.pills[1].rect.height > rest.pills[1].rect.height);
        for pair in morphed.pills.windows(2) {
            assert!(!pair[0].rect.intersects(pair[1].rect));
            assert!(pair[1].rect.y - pair[0].rect.bottom() >= PILL_GAP_PX);
        }
    }
}
