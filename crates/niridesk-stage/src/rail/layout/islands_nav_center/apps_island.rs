//! Island 2 (Running applications dock with real HiDPI `.desktop` app icons or monogram fallback).

use super::super::builder::{RailDrawCtx, RailDrawOut};
use super::super::types::{RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailTextAlign, RailTextDraw};
use super::sanitize_rail_text;
use crate::layout::IntRect;

pub(super) fn emit_apps_island(ctx: &RailDrawCtx<'_>, out: &mut RailDrawOut<'_>) {
    if !ctx.show_apps_island {
        return;
    }

    let state = ctx.state;
    let vertical = ctx.vertical;
    let rail_w = ctx.rail_w;
    let track_origin_cross = ctx.track_origin_cross;
    let inner_pad = ctx.inner_pad;
    let inner_r = ctx.inner_r;
    let btn_cross = ctx.btn_cross;
    let btn_cross_inset = ctx.btn_cross_inset;
    let app_cell = ctx.app_cell;
    let app_gap = ctx.app_gap;
    let hovered_target = ctx.hovered_target;

    let fills = &mut *out.fills;
    let texts = &mut *out.texts;
    let icons = &mut *out.icons;
    let hit_boxes = &mut *out.hit_boxes;

    let mut acur = ctx.apps_pos.saturating_add(inner_pad);
    let apps_limit = ctx
        .apps_pos
        .saturating_add(ctx.apps_len)
        .saturating_sub(inner_pad)
        .saturating_add(2);
    let app_icon_px = 20_i32;

    for app in state.apps.iter().take(ctx.max_apps_budget) {
        if acur.saturating_add(app_cell) > apps_limit {
            break;
        }
        let target = RailHitTarget::AppWindow(app.window_id);
        let hovered = hovered_target == Some(&target);
        let app_rect = ctx.make_rect(acur, app_cell, btn_cross_inset, btn_cross);

        if app.focused || hovered {
            fills.push(RailFillRect {
                rect: app_rect,
                radius_px: inner_r,
                rgba: if app.focused {
                    ctx.accent_soft_f
                } else {
                    ctx.hover_f
                },
            });
        }

        // Center the 20×20 real HiDPI app icon slightly shifted to leave crisp room for pips.
        let icon_cross_inset = if vertical {
            (rail_w - app_icon_px) / 2
        } else {
            (rail_w - app_icon_px) / 2 - 2
        };
        let icon_rect = ctx.make_rect(
            acur.saturating_add((app_cell - app_icon_px) / 2),
            app_icon_px,
            icon_cross_inset,
            app_icon_px,
        );
        if let Some(hash) = app.icon_hash.filter(|&h| h != 0) {
            icons.push(RailIconDraw {
                rect: icon_rect,
                icon_hash: hash,
                fallback_badge: false,
            });
        } else {
            let sanitized_lbl = sanitize_rail_text(&app.label, 3);
            let monogram = if sanitized_lbl.is_empty() {
                sanitize_rail_text(&app.app_id, 1)
                    .chars()
                    .next()
                    .map(|c| c.to_ascii_uppercase().to_string())
                    .unwrap_or_else(|| "·".to_string())
            } else {
                sanitized_lbl
            };
            texts.push(RailTextDraw {
                rect: icon_rect,
                text: monogram,
                logical_px: 10.5,
                bold: app.focused,
                mono: true,
                color_rgba: if app.focused {
                    ctx.accent_u8
                } else {
                    ctx.ink_u8
                },
                align: RailTextAlign::Center,
            });
        }

        // Focused indicator bar OR multi-window pips (`1..=4` dots matching `running_apps.rs`).
        let pip_count = i32::from(app.window_count.clamp(1, 4));
        if pip_count > 1 {
            let total_w = pip_count * 3 + (pip_count - 1) * 2;
            let base_major = acur.saturating_add((app_cell - total_w) / 2);
            for p in 0..pip_count {
                let pip_rect = if vertical {
                    IntRect::new(
                        track_origin_cross.saturating_add(3),
                        base_major.saturating_add(p * 5),
                        3,
                        3,
                    )
                } else {
                    IntRect::new(
                        base_major.saturating_add(p * 5),
                        track_origin_cross.saturating_add(rail_w).saturating_sub(6),
                        3,
                        3,
                    )
                };
                fills.push(RailFillRect {
                    rect: pip_rect,
                    radius_px: 1.5,
                    rgba: if app.focused && p == 0 {
                        ctx.accent_f
                    } else {
                        ctx.muted_dot_f
                    },
                });
            }
        } else if app.focused {
            let bar_rect = if vertical {
                IntRect::new(
                    track_origin_cross.saturating_add(3),
                    acur.saturating_add(10),
                    3,
                    14,
                )
            } else {
                IntRect::new(
                    acur.saturating_add(11),
                    track_origin_cross.saturating_add(rail_w).saturating_sub(6),
                    12,
                    3,
                )
            };
            fills.push(RailFillRect {
                rect: bar_rect,
                radius_px: 1.5,
                rgba: ctx.accent_f,
            });
        }

        hit_boxes.push(RailHitBox {
            rect: app_rect,
            target,
        });
        acur = acur.saturating_add(app_cell).saturating_add(app_gap);
    }
}
