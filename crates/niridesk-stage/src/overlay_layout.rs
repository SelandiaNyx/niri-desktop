//! Pure logical scene builders for `niridesk-stage`'s optical `Micro-OSD` and `Rail Tooltip`
//! `Layer::Overlay` surfaces (`v0.4.0`).
//!
//! # Responsibilities
//! - Emits [`RailSceneLayout`] draw lists reusing `StageGpuPipeline::render_rail_surface` and
//!   `RailUiOverlayPass` (zero extra shaders, zero extra GL contexts, zero GTK dependencies).
//! - Computes 4-edge screen-clamped [`TooltipPlacement`] matching GTK4 `RailTooltipSurface`'s
//!   `6px` gap outside the rail exclusive zone and `8px` monitor-edge safety clamp.
//!
//! # Non-Responsibilities
//! - Does NOT create Wayland surfaces, arm timers, or call EGL/GLES directly.

use niridesk_design::ResolvedTheme;
use niridesk_ipc::stage::{StageOsdState, StageOsdTone, StageTooltipState};

use crate::cli::StageEdge;
use crate::layout::{IntRect, StagePillSpec, StageSurfaceGeometry};
use crate::rail::{
    RailFillRect, RailMeterAxis, RailMeterBar, RailSceneLayout, RailTextAlign, RailTextDraw,
};

/// Transparent outer shadow padding shared with `niridesk-stage-rail` (`px`).
pub const OVERLAY_SHADOW_PAD_PX: i32 = 14;
/// Gap between the optical rail's exclusive zone edge and the tooltip pill (`px`).
pub const TOOLTIP_RAIL_GAP_PX: i32 = 6;
/// Safety margin keeping tooltip pills inside monitor corners (`px`).
pub const TOOLTIP_EDGE_CLAMP_PX: i32 = 8;

/// Computed Layer-Shell placement for `niridesk-stage-tooltip` (edge anchor + TRBL margins).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooltipPlacement {
    pub edge: StageEdge,
    /// Layer-shell anchor edge for major axis (`true` = anchored at Top/Left, `false` = Bottom/Right).
    pub anchor_top_or_left: bool,
    /// Margins `[top, right, bottom, left]` compensating for `shadow_pad_px`.
    pub margins: [i32; 4],
    pub surface_w: i32,
    pub surface_h: i32,
}

fn estimate_text_px(text: &str, char_px: f32) -> f32 {
    let mut w = 0.0_f32;
    for ch in text.chars() {
        if ch.is_ascii() {
            w += char_px * 0.62;
        } else {
            w += char_px * 1.06;
        }
    }
    w
}

fn color_u8(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [r, g, b, a]
}

fn color_f32(r: u8, g: u8, b: u8, a: f32) -> [f32; 4] {
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        a,
    ]
}

/// Build the pure single-pill optical `Micro-OSD` scene layout for `StageGpuPipeline`.
pub fn build_osd_scene(state: &StageOsdState, theme: &ResolvedTheme) -> RailSceneLayout {
    let clean = state.sanitized();
    let pad = OVERLAY_SHADOW_PAD_PX;
    let has_progress = clean.progress.is_some();
    let val_text = clean.value_label.as_deref().unwrap_or("");
    let val_w = if val_text.is_empty() {
        0
    } else {
        (estimate_text_px(val_text, 12.5).ceil() as i32).clamp(36, 92)
    };
    let title_est = estimate_text_px(&clean.title, 11.5).ceil() as i32;
    let pill_w = (44 + title_est.clamp(120, 224) + if val_w > 0 { val_w + 12 } else { 0 } + 16)
        .clamp(256, 360);
    let pill_h = 48;
    let surface_w = pill_w + pad * 2;
    let surface_h = pill_h + pad * 2;
    let radius = f32::from(theme.geometry.island_radius_px).clamp(12.0, 24.0);

    let pill_rect = IntRect::new(pad, pad, pill_w, pill_h);
    let geometry = StageSurfaceGeometry {
        edge: StageEdge::Bottom,
        surface_width: surface_w,
        surface_height: surface_h,
        rail_width_px: pill_h,
        margin_px: clean.bottom_margin_px,
        shadow_pad_px: pad,
        exclusive_zone: 0,
        pills: vec![StagePillSpec {
            id: "osd",
            rect: pill_rect,
            radius_px: radius,
        }],
    };

    let pal = &theme.roles;
    let (accent_rgb, muted_alpha) = match clean.tone {
        StageOsdTone::Normal => (pal.accent, 1.0_f32),
        StageOsdTone::Warn => (pal.warning, 1.0_f32),
        StageOsdTone::Muted => (pal.ink_muted, 0.72_f32),
    };
    let text_primary = color_u8(
        pal.ink.r,
        pal.ink.g,
        pal.ink.b,
        if clean.tone == StageOsdTone::Muted { 205 } else { 255 },
    );
    let value_rgba = color_u8(accent_rgb.r, accent_rgb.g, accent_rgb.b, 255);

    let mut fills = Vec::with_capacity(4);
    let mut texts = Vec::with_capacity(2);
    let mut meters = Vec::with_capacity(1);

    // Subtle crisp glass rim border accent inside pill perimeter.
    fills.push(RailFillRect {
        rect: IntRect::new(pad + 1, pad + 1, pill_w - 2, pill_h - 2),
        radius_px: (radius - 1.0).max(8.0),
        rgba: color_f32(pal.surface_high.r, pal.surface_high.g, pal.surface_high.b, 0.28),
    });

    // Left visual indicator: either color-picker swatch circle or tone-tinted status badge.
    let badge_x = pad + 14;
    let badge_y = pad + (pill_h - 20) / 2;
    if let Some([r, g, b]) = clean.swatch_rgb {
        let luminance = 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
        let ring = if luminance < 110.0 {
            [1.0, 1.0, 1.0, 0.40]
        } else {
            [0.0, 0.0, 0.0, 0.25]
        };
        fills.push(RailFillRect {
            rect: IntRect::new(badge_x - 1, badge_y - 1, 22, 22),
            radius_px: 11.0,
            rgba: ring,
        });
        fills.push(RailFillRect {
            rect: IntRect::new(badge_x, badge_y, 20, 20),
            radius_px: 10.0,
            rgba: color_f32(r, g, b, 1.0),
        });
    } else {
        fills.push(RailFillRect {
            rect: IntRect::new(badge_x + 1, badge_y + 1, 18, 18),
            radius_px: 9.0,
            rgba: color_f32(accent_rgb.r, accent_rgb.g, accent_rgb.b, 0.20 * muted_alpha),
        });
        fills.push(RailFillRect {
            rect: IntRect::new(badge_x + 6, badge_y + 6, 8, 8),
            radius_px: 4.0,
            rgba: color_f32(accent_rgb.r, accent_rgb.g, accent_rgb.b, 0.95 * muted_alpha),
        });
    }

    let mid_x = badge_x + 30;
    let right_pad = pad + 14;
    let mid_w = (surface_w - right_pad - val_w - if val_w > 0 { 10 } else { 0 } - mid_x).max(60);

    if has_progress {
        texts.push(RailTextDraw {
            rect: IntRect::new(mid_x, pad + 8, mid_w, 18),
            text: clean.title,
            logical_px: 11.5,
            bold: true,
            mono: false,
            color_rgba: text_primary,
            align: RailTextAlign::Left,
        });
        let frac = clean.progress.unwrap_or(0.0).clamp(0.0, 1.0);
        meters.push(RailMeterBar {
            track_rect: IntRect::new(mid_x, pad + 31, mid_w, 6),
            fill_fraction: frac,
            fill_rgba: color_f32(accent_rgb.r, accent_rgb.g, accent_rgb.b, 0.96 * muted_alpha),
            track_rgba: color_f32(pal.hairline.r, pal.hairline.g, pal.hairline.b, 0.42),
            axis: RailMeterAxis::Horizontal,
        });
    } else {
        texts.push(RailTextDraw {
            rect: IntRect::new(mid_x, pad + 13, mid_w, 22),
            text: clean.title,
            logical_px: 12.0,
            bold: true,
            mono: false,
            color_rgba: text_primary,
            align: RailTextAlign::Left,
        });
    }

    if !val_text.is_empty() && val_w > 0 {
        texts.push(RailTextDraw {
            rect: IntRect::new(surface_w - right_pad - val_w, pad + 13, val_w, 22),
            text: val_text.to_string(),
            logical_px: 12.5,
            bold: true,
            mono: true,
            color_rgba: value_rgba,
            align: RailTextAlign::Right,
        });
    }

    RailSceneLayout {
        geometry,
        hit_boxes: Vec::new(),
        fills,
        texts,
        icons: Vec::new(),
        meters,
    }
}

/// Compute screen-clamped Layer-Shell anchor and margins for `niridesk-stage-tooltip`.
pub fn compute_stage_tooltip_placement(
    state: &StageTooltipState,
    pill_w: i32,
    pill_h: i32,
    shadow_pad: i32,
) -> TooltipPlacement {
    let edge = StageEdge::from_slug(&state.edge).unwrap_or(StageEdge::Left);
    let mon_w = state.monitor_w.max(640);
    let mon_h = state.monitor_h.max(480);
    let cross_margin = TOOLTIP_RAIL_GAP_PX;
    let surface_w = pill_w + shadow_pad * 2;
    let surface_h = pill_h + shadow_pad * 2;

    let major_margin = match edge {
        StageEdge::Top | StageEdge::Bottom => {
            let max_left = (mon_w - pill_w - TOOLTIP_EDGE_CLAMP_PX).max(TOOLTIP_EDGE_CLAMP_PX);
            (state.anchor_x - pill_w / 2).clamp(TOOLTIP_EDGE_CLAMP_PX, max_left)
        }
        StageEdge::Left | StageEdge::Right => {
            let max_top = (mon_h - pill_h - TOOLTIP_EDGE_CLAMP_PX).max(TOOLTIP_EDGE_CLAMP_PX);
            (state.anchor_y - pill_h / 2).clamp(TOOLTIP_EDGE_CLAMP_PX, max_top)
        }
    };

    // Compensate for transparent outer shadow pad so the visible glass pill aligns cleanly.
    let cross_eff = (cross_margin - shadow_pad).max(-shadow_pad);
    let major_eff = (major_margin - shadow_pad).max(-shadow_pad);
    let margins = match edge {
        StageEdge::Top => [cross_eff, 0, 0, major_eff],
        StageEdge::Bottom => [0, 0, cross_eff, major_eff],
        StageEdge::Left => [major_eff, 0, 0, cross_eff],
        StageEdge::Right => [major_eff, cross_eff, 0, 0],
    };

    TooltipPlacement {
        edge,
        anchor_top_or_left: true,
        margins,
        surface_w,
        surface_h,
    }
}

/// Build the pure 1-or-2-line optical `Rail Tooltip` scene layout + clamped screen placement.
pub fn build_tooltip_scene(
    state: &StageTooltipState,
    theme: &ResolvedTheme,
) -> (RailSceneLayout, TooltipPlacement) {
    let clean = state.sanitized();
    let pad = OVERLAY_SHADOW_PAD_PX;
    let primary_w = estimate_text_px(&clean.primary, 11.5).ceil() as i32;
    let tech_w = clean
        .tech_id
        .as_deref()
        .map(|s| (estimate_text_px(s, 10.0).ceil() as i32 + 12).clamp(28, 168))
        .unwrap_or(0);
    let row1_w = primary_w + if tech_w > 0 { 6 + tech_w } else { 0 };
    let sec_w = clean
        .secondary
        .as_deref()
        .map(|s| estimate_text_px(s, 10.5).ceil() as i32)
        .unwrap_or(0);

    let max_pill_w = (clean.monitor_w - 2 * TOOLTIP_EDGE_CLAMP_PX).clamp(84, 460);
    let pill_w = (row1_w.max(sec_w) + 24).clamp(84, max_pill_w);
    let has_sec = clean.secondary.is_some();
    let pill_h = if has_sec { 54 } else { 34 };
    let radius = f32::from(theme.geometry.island_radius_px).clamp(10.0, 18.0);
    let placement = compute_stage_tooltip_placement(&clean, pill_w, pill_h, pad);

    let geometry = StageSurfaceGeometry {
        edge: placement.edge,
        surface_width: placement.surface_w,
        surface_height: placement.surface_h,
        rail_width_px: pill_h,
        margin_px: 0,
        shadow_pad_px: pad,
        exclusive_zone: 0,
        pills: vec![StagePillSpec {
            id: "tooltip",
            rect: IntRect::new(pad, pad, pill_w, pill_h),
            radius_px: radius,
        }],
    };

    let pal = &theme.roles;
    let mut fills = Vec::with_capacity(2);
    let mut texts = Vec::with_capacity(3);

    fills.push(RailFillRect {
        rect: IntRect::new(pad + 1, pad + 1, pill_w - 2, pill_h - 2),
        radius_px: (radius - 1.0).max(6.0),
        rgba: color_f32(pal.surface_high.r, pal.surface_high.g, pal.surface_high.b, 0.34),
    });

    let inner_x = pad + 12;
    let inner_w = (pill_w - 24).max(40);
    let row1_y = if has_sec { pad + 7 } else { pad + 8 };
    let p_draw_w = if tech_w > 0 {
        (inner_w - tech_w - 6).max(32)
    } else {
        inner_w
    };
    texts.push(RailTextDraw {
        rect: IntRect::new(inner_x, row1_y, p_draw_w, 18),
        text: clean.primary,
        logical_px: 11.5,
        bold: true,
        mono: false,
        color_rgba: color_u8(pal.ink.r, pal.ink.g, pal.ink.b, 255),
        align: RailTextAlign::Left,
    });

    if let Some(tid) = clean.tech_id {
        let bx = (inner_x + primary_w.min(p_draw_w) + 6).min(pad + pill_w - 12 - tech_w);
        fills.push(RailFillRect {
            rect: IntRect::new(bx, row1_y + 1, tech_w, 16),
            radius_px: 5.0,
            rgba: color_f32(pal.accent.r, pal.accent.g, pal.accent.b, 0.16),
        });
        texts.push(RailTextDraw {
            rect: IntRect::new(bx + 4, row1_y + 1, (tech_w - 8).max(16), 16),
            text: tid,
            logical_px: 10.0,
            bold: false,
            mono: true,
            color_rgba: color_u8(pal.accent.r, pal.accent.g, pal.accent.b, 255),
            align: RailTextAlign::Center,
        });
    }

    if let Some(sec) = clean.secondary {
        texts.push(RailTextDraw {
            rect: IntRect::new(inner_x, pad + 29, inner_w, 17),
            text: sec,
            logical_px: 10.5,
            bold: false,
            mono: false,
            color_rgba: color_u8(pal.ink_secondary.r, pal.ink_secondary.g, pal.ink_secondary.b, 240),
            align: RailTextAlign::Left,
        });
    }

    (
        RailSceneLayout {
            geometry,
            hit_boxes: Vec::new(),
            fills,
            texts,
            icons: Vec::new(),
            meters: Vec::new(),
        },
        placement,
    )
}

#[cfg(test)]
mod tests {
    use niridesk_design::{ColorMode, EyeCareMode, all_presets};

    use super::*;

    #[test]
    fn osd_scene_renders_cleanly_across_all_19_presets_and_tones() {
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                for (tone, progress, swatch) in [
                    (StageOsdTone::Normal, Some(0.65), None),
                    (StageOsdTone::Warn, Some(1.25), None),
                    (StageOsdTone::Muted, None, Some([57, 197, 187])),
                ] {
                    let scene = build_osd_scene(
                        &StageOsdState {
                            title: "音量调节".to_string(),
                            value_label: Some("125%".to_string()),
                            progress,
                            swatch_rgb: swatch,
                            tone,
                            ..StageOsdState::default()
                        },
                        &theme,
                    );
                    assert_eq!(scene.geometry.exclusive_zone, 0);
                    assert_eq!(scene.geometry.pills.len(), 1);
                    assert!(!scene.geometry.build_squircle_blur_rects(4.0).is_empty());
                    assert_eq!(scene.meters.len(), usize::from(progress.is_some()));
                }
            }
        }
    }

    #[test]
    fn tooltip_scene_clamps_cleanly_across_all_four_edges() {
        let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        for (edge, ax, ay) in [
            ("left", 24, -100),
            ("left", 24, 5000),
            ("right", 1900, 500),
            ("top", -50, 24),
            ("bottom", 5000, 1060),
        ] {
            let (scene, placement) = build_tooltip_scene(
                &StageTooltipState {
                    primary: "输入法 Fcitx5".to_string(),
                    tech_id: Some("fcitx5".to_string()),
                    secondary: Some("当前状态：拼音".to_string()),
                    edge: edge.to_string(),
                    anchor_x: ax,
                    anchor_y: ay,
                    monitor_w: 1920,
                    monitor_h: 1080,
                },
                &theme,
            );
            assert_eq!(scene.geometry.exclusive_zone, 0);
            assert_eq!(scene.geometry.pills.len(), 1);
            assert!(scene.geometry.surface_width <= 460 + OVERLAY_SHADOW_PAD_PX * 2);
            assert_eq!(scene.geometry.surface_height, 54 + OVERLAY_SHADOW_PAD_PX * 2);
            assert_eq!(scene.texts.len(), 3);
            assert!(placement.surface_w == scene.geometry.surface_width);
            assert!(placement.surface_h == scene.geometry.surface_height);
            match placement.edge {
                StageEdge::Left | StageEdge::Right => {
                    assert!(placement.margins[0] >= TOOLTIP_EDGE_CLAMP_PX - OVERLAY_SHADOW_PAD_PX);
                    assert!(placement.margins[0] + scene.geometry.surface_height <= 1080 + OVERLAY_SHADOW_PAD_PX);
                }
                StageEdge::Top | StageEdge::Bottom => {
                    assert!(placement.margins[3] >= TOOLTIP_EDGE_CLAMP_PX - OVERLAY_SHADOW_PAD_PX);
                    assert!(placement.margins[3] + scene.geometry.surface_width <= 1920 + OVERLAY_SHADOW_PAD_PX);
                }
            }
        }
    }
}
