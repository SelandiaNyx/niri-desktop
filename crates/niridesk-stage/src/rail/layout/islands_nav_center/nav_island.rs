//! Island 1 (Nav: brand SVG emblem + divider + workspaces + column pips).

use super::super::builder::{RailDrawCtx, RailDrawOut};
use super::super::types::{RailFillRect, RailHitBox, RailHitTarget, RailTextAlign, RailTextDraw, rgb_to_f32};
use super::sanitize_rail_text;
use crate::layout::IntRect;

pub(super) fn emit_nav_island(ctx: &RailDrawCtx<'_>, out: &mut RailDrawOut<'_>) {
    let state = ctx.state;
    let r = &ctx.theme.roles;
    let vertical = ctx.vertical;
    let rail_w = ctx.rail_w;
    let track_origin_cross = ctx.track_origin_cross;
    let inner_pad = ctx.inner_pad;
    let inner_r = ctx.inner_r;
    let divider_span = ctx.divider_span;
    let btn_cross = ctx.btn_cross;
    let btn_cross_inset = ctx.btn_cross_inset;
    let hovered_target = ctx.hovered_target;

    let fills = &mut *out.fills;
    let texts = &mut *out.texts;
    let icons = &mut *out.icons;
    let hit_boxes = &mut *out.hit_boxes;

    let mut cur = ctx.nav_pos.saturating_add(inner_pad);
    let (brand_major, brand_cross) = if vertical { (28, 28) } else { (40, 20) };
    ctx.push_icon_button_sized(
        fills,
        icons,
        hit_boxes,
        cur,
        ctx.brand_span,
        brand_major,
        brand_cross,
        "brand",
        RailHitTarget::Launcher,
        None,
        ctx.accent_soft_f,
    );
    cur = cur.saturating_add(ctx.brand_span);
    if !state.show_workspaces {
        return;
    }

    ctx.push_divider(fills, cur);
    cur = cur.saturating_add(divider_span);

    let slide_px = if ctx.ws_slide_offset.is_finite() {
        (ctx.ws_slide_offset * 4.0).round().clamp(-16.0, 16.0) as i32
    } else {
        0
    };
    let nav_limit = ctx
        .nav_pos
        .saturating_add(ctx.nav_len)
        .saturating_sub(inner_pad)
        .saturating_add(2);

    for (ws, &w_span) in state.workspaces.iter().take(10).zip(ctx.ws_widths.iter()) {
        if cur.saturating_add(w_span) > nav_limit {
            break;
        }
        let target = RailHitTarget::Workspace(ws.idx);
        let hovered = hovered_target == Some(&target);
        let is_empty = !ws.active && !ws.occupied;
        let cell_rect = ctx.make_rect(cur, w_span, btn_cross_inset, btn_cross);

        if ws.active {
            let active_pos = cur.saturating_add(slide_px);
            let active_rect = ctx.make_rect(active_pos, w_span, btn_cross_inset, btn_cross);
            fills.push(RailFillRect {
                rect: active_rect,
                radius_px: inner_r,
                rgba: ctx.accent_f,
            });
            let has_pips = ws.column_count > 1;
            let lbl_rect = if !vertical && has_pips {
                ctx.make_rect(
                    active_pos.saturating_add(2),
                    (w_span - 12).max(12),
                    btn_cross_inset,
                    btn_cross,
                )
            } else if vertical && has_pips {
                ctx.make_rect(
                    active_pos.saturating_add(1),
                    (w_span - 8).max(12),
                    btn_cross_inset,
                    btn_cross,
                )
            } else {
                active_rect
            };
            let clean_name = ws
                .name
                .as_deref()
                .map(|s| sanitize_rail_text(s, 3))
                .filter(|s| !s.is_empty());
            texts.push(RailTextDraw {
                rect: lbl_rect,
                text: match clean_name {
                    Some(short) if !vertical => format!("{}·{short}", ws.idx),
                    Some(_) => format!("{}·", ws.idx),
                    None => ws.idx.to_string(),
                },
                logical_px: 12.0,
                bold: true,
                mono: true,
                color_rgba: ctx.on_accent_u8,
                align: RailTextAlign::Center,
            });
            if has_pips {
                let pip_n = i32::from(ws.column_count.min(4));
                let pip_color = rgb_to_f32(r.on_accent.r, r.on_accent.g, r.on_accent.b, 0.85);
                if vertical {
                    let row_w = pip_n * 3 + (pip_n - 1) * 2;
                    let sx = track_origin_cross.saturating_add((rail_w - row_w) / 2);
                    let py = active_pos.saturating_add(w_span).saturating_sub(7);
                    for p in 0..pip_n {
                        fills.push(RailFillRect {
                            rect: IntRect::new(sx.saturating_add(p * 5), py, 3, 3),
                            radius_px: 1.5,
                            rgba: pip_color,
                        });
                    }
                } else {
                    let col_h = pip_n * 3 + (pip_n - 1) * 2;
                    let sy = track_origin_cross.saturating_add((rail_w - col_h) / 2);
                    let px = active_pos.saturating_add(w_span).saturating_sub(9);
                    for p in 0..pip_n {
                        fills.push(RailFillRect {
                            rect: IntRect::new(px, sy.saturating_add(p * 5), 3, 3),
                            radius_px: 1.5,
                            rgba: pip_color,
                        });
                    }
                }
            }
        } else if !is_empty || hovered {
            fills.push(RailFillRect {
                rect: cell_rect,
                radius_px: inner_r,
                rgba: if hovered {
                    ctx.hover_f
                } else {
                    ctx.subtle_cell_f
                },
            });
            let has_name = ws
                .name
                .as_deref()
                .is_some_and(|s| !sanitize_rail_text(s, 3).is_empty());
            texts.push(RailTextDraw {
                rect: cell_rect,
                text: if has_name {
                    format!("{}·", ws.idx)
                } else {
                    ws.idx.to_string()
                },
                logical_px: 11.5,
                bold: false,
                mono: true,
                color_rgba: ctx.ink_u8,
                align: RailTextAlign::Center,
            });
        } else {
            let dot_d = 6_i32;
            let dot_rect = ctx.make_rect(
                cur.saturating_add((w_span - dot_d) / 2),
                dot_d,
                (rail_w - dot_d) / 2,
                dot_d,
            );
            fills.push(RailFillRect {
                rect: dot_rect,
                radius_px: 3.0,
                rgba: ctx.muted_dot_f,
            });
        }

        hit_boxes.push(RailHitBox {
            rect: cell_rect,
            target,
        });
        cur = cur.saturating_add(w_span).saturating_add(ctx.ws_gap);
    }
}
