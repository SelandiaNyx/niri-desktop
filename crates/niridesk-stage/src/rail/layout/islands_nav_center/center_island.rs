//! Island 3 (Center Dynamic Island: clock + recording + cast + focus timer + media + dots +
//! bounded custom capsules).

use super::super::builder::{RailDrawCtx, RailDrawOut};
use super::super::types::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterAxis, RailMeterBar,
    RailTextAlign, RailTextDraw,
};
use super::{measure_capsule_span, sanitize_rail_text};
use crate::layout::IntRect;

pub(super) fn emit_center_island(ctx: &RailDrawCtx<'_>, out: &mut RailDrawOut<'_>) {
    let state = ctx.state;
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
    let meters = &mut *out.meters;
    let hit_boxes = &mut *out.hit_boxes;

    let center_end = ctx
        .center_pos
        .saturating_add(ctx.actual_center_len)
        .saturating_sub(inner_pad);
    let mut ccur = ctx.center_pos.saturating_add(inner_pad);
    let avail_center = center_end.saturating_sub(ccur);
    if avail_center <= 0 {
        return;
    }
    let activity_deduct = if ctx.center_has_activity {
        divider_span.saturating_add(ctx.activity_span)
    } else {
        0
    };
    let clock_span = ctx
        .actual_center_len
        .saturating_sub(inner_pad.saturating_mul(2))
        .saturating_sub(activity_deduct)
        .max(48)
        .min(avail_center);
    let clk_rect = ctx.make_rect(ccur, clock_span, btn_cross_inset, btn_cross);

    if hovered_target == Some(&RailHitTarget::Clock) {
        fills.push(RailFillRect {
            rect: clk_rect,
            radius_px: inner_r,
            rgba: ctx.hover_f,
        });
    }

    if vertical {
        // Classic 3-line stacked vertical clock: HH / MM / Day
        let safe_primary = sanitize_rail_text(&state.clock_primary, 16);
        let (hh, mm) = safe_primary.split_once(':').unwrap_or((&safe_primary, ""));
        let safe_sec = state
            .clock_secondary
            .as_deref()
            .map(|s| sanitize_rail_text(s, 24))
            .filter(|s| !s.is_empty());
        let hh_top = if safe_sec.is_some() {
            ccur.saturating_add(2)
        } else {
            ccur.saturating_add(4)
        };
        let mm_top = if safe_sec.is_some() {
            ccur.saturating_add(19)
        } else {
            ccur.saturating_add(21)
        };
        let clk_w = (rail_w - 4).max(1);
        let hh_rect = IntRect::new(track_origin_cross.saturating_add(2), hh_top, clk_w, 18);
        let mm_rect = IntRect::new(track_origin_cross.saturating_add(2), mm_top, clk_w, 16);
        texts.push(RailTextDraw {
            rect: hh_rect,
            text: hh.to_string(),
            logical_px: 13.0,
            bold: true,
            mono: true,
            color_rgba: ctx.ink_u8,
            align: RailTextAlign::Center,
        });
        if !mm.is_empty() && clock_span >= 35 {
            texts.push(RailTextDraw {
                rect: mm_rect,
                text: mm.to_string(),
                logical_px: 12.0,
                bold: false,
                mono: true,
                color_rgba: ctx.muted_u8,
                align: RailTextAlign::Center,
            });
        }
        if clock_span >= 50
            && let Some(sec) = safe_sec
        {
            let day_rect = IntRect::new(
                track_origin_cross.saturating_add(2),
                ccur.saturating_add(36),
                clk_w,
                14,
            );
            texts.push(RailTextDraw {
                rect: day_rect,
                text: sec,
                logical_px: 9.0,
                bold: false,
                mono: false,
                color_rgba: ctx.muted_u8,
                align: RailTextAlign::Center,
            });
        }
    } else {
        texts.push(RailTextDraw {
            rect: clk_rect,
            text: sanitize_rail_text(ctx.clock_inline_text, 48),
            logical_px: 12.5,
            bold: true,
            mono: true,
            color_rgba: ctx.ink_u8,
            align: RailTextAlign::Center,
        });
    }
    hit_boxes.push(RailHitBox {
        rect: clk_rect,
        target: RailHitTarget::Clock,
    });
    ccur = ccur.saturating_add(clock_span);

    if !ctx.center_has_activity || center_end.saturating_sub(ccur) < divider_span {
        return;
    }

    ctx.push_divider(fills, ccur);
    ccur = ccur.saturating_add(divider_span);
    let pill_h = (btn_cross - 4).max(4);
    let pill_r = ((btn_cross - 4).max(0) as f32) * 0.5;

    let rem_rec = center_end.saturating_sub(ccur);
    if state.recording_active && rem_rec >= 20 {
        let rec_span = (if vertical { 24 } else { 60 }).min(rem_rec);
        let rec_rect = ctx.make_rect(ccur, rec_span, btn_cross_inset.saturating_add(2), pill_h);
        fills.push(RailFillRect {
            rect: rec_rect,
            radius_px: pill_r,
            rgba: ctx.err_f,
        });
        let rec_txt = match state
            .recording_label
            .as_deref()
            .map(|s| sanitize_rail_text(s, 16))
            .filter(|s| !s.is_empty())
        {
            Some(lbl) if !vertical => format!("● {lbl}"),
            _ => "●".to_string(),
        };
        texts.push(RailTextDraw {
            rect: rec_rect,
            text: rec_txt,
            logical_px: 10.0,
            bold: true,
            mono: true,
            color_rgba: [255, 255, 255, 255],
            align: RailTextAlign::Center,
        });
        hit_boxes.push(RailHitBox {
            rect: rec_rect,
            target: RailHitTarget::Recording,
        });
        ccur = ccur.saturating_add(rec_span).saturating_add(2);
    }

    let rem_cast = center_end.saturating_sub(ccur);
    if ctx.cast_visible && rem_cast >= 20 {
        let cast_span = (if vertical { 24 } else { 64 }).min(rem_cast);
        let cast_rect = ctx.make_rect(ccur, cast_span, btn_cross_inset.saturating_add(2), pill_h);
        let is_hovered = hovered_target == Some(&RailHitTarget::CastPill);
        let cast_bg = if state.active_cast_dynamic {
            if is_hovered {
                ctx.accent_f
            } else {
                ctx.accent_soft_f
            }
        } else if is_hovered {
            ctx.warn_f
        } else {
            ctx.warn_soft_f
        };
        fills.push(RailFillRect {
            rect: cast_rect,
            radius_px: pill_r,
            rgba: cast_bg,
        });
        let cast_fg = if is_hovered {
            ctx.on_accent_u8
        } else if state.active_cast_dynamic {
            ctx.accent_u8
        } else {
            ctx.warn_u8
        };
        let cast_txt = if vertical {
            state.active_cast_count.min(9).to_string()
        } else if let Some(lbl) = state
            .active_cast_label
            .as_deref()
            .map(|s| sanitize_rail_text(s, 24))
            .filter(|s| !s.is_empty())
        {
            lbl
        } else {
            format!("CAST {}", state.active_cast_count)
        };
        texts.push(RailTextDraw {
            rect: cast_rect,
            text: cast_txt,
            logical_px: 10.0,
            bold: true,
            mono: true,
            color_rgba: cast_fg,
            align: RailTextAlign::Center,
        });
        hit_boxes.push(RailHitBox {
            rect: cast_rect,
            target: RailHitTarget::CastPill,
        });
        ccur = ccur.saturating_add(cast_span).saturating_add(2);
    }

    let rem_tm = center_end.saturating_sub(ccur);
    if let Some(ref timer) = state.focus_timer_label
        && rem_tm >= 20
    {
        let tm_span = (if vertical { 32 } else { 56 }).min(rem_tm);
        let tm_rect = ctx.make_rect(ccur, tm_span, btn_cross_inset, btn_cross);
        fills.push(RailFillRect {
            rect: tm_rect,
            radius_px: inner_r,
            rgba: ctx.accent_soft_f,
        });
        texts.push(RailTextDraw {
            rect: tm_rect,
            text: sanitize_rail_text(timer, 16),
            logical_px: 10.0,
            bold: true,
            mono: true,
            color_rgba: ctx.accent_u8,
            align: RailTextAlign::Center,
        });
        hit_boxes.push(RailHitBox {
            rect: tm_rect,
            target: RailHitTarget::QuickDeck,
        });
        ccur = ccur.saturating_add(tm_span).saturating_add(2);
    }

    let max_media_rem = center_end.saturating_sub(ccur);
    if ctx.media_visible && max_media_rem >= 24 {
        let pill_span = ctx.media_span.min(max_media_rem);
        let pill_rect = ctx.make_rect(ccur, pill_span, btn_cross_inset, btn_cross);
        let is_hovered = hovered_target == Some(&RailHitTarget::MediaCapsule);
        let fill_rgba = if state.media_island_open || state.media_playing {
            ctx.accent_soft_f
        } else if is_hovered {
            ctx.hover_f
        } else {
            ctx.subtle_cell_f
        };
        fills.push(RailFillRect {
            rect: pill_rect,
            radius_px: inner_r,
            rgba: fill_rgba,
        });

        let icon_px = 14_i32;
        let has_prog = state.media_progress_permille.is_some();
        let vertical_shift = if has_prog && !vertical { -2 } else { 0 };
        let icon_cross_inset = ((rail_w - icon_px) / 2 + vertical_shift).max(2);

        if !vertical && pill_span >= 54 {
            let icon_rect = ctx.make_rect(ccur.saturating_add(7), icon_px, icon_cross_inset, icon_px);
            if let Some(h) = state.ui_icon_hash("media") {
                icons.push(RailIconDraw {
                    rect: icon_rect,
                    icon_hash: h,
                    fallback_badge: false,
                });
            }
            if let Some(short) = ctx.media_short_title {
                let txt_rect = ctx.make_rect(
                    ccur.saturating_add(24),
                    (pill_span - 30).max(16),
                    btn_cross_inset,
                    (btn_cross - 3).max(14),
                );
                texts.push(RailTextDraw {
                    rect: txt_rect,
                    text: sanitize_rail_text(short, 32),
                    logical_px: 10.5,
                    bold: state.media_playing,
                    mono: false,
                    color_rgba: if state.media_playing {
                        ctx.ink_u8
                    } else {
                        ctx.muted_u8
                    },
                    align: RailTextAlign::Center,
                });
            }
        } else {
            let icon_rect = ctx.make_rect(
                ccur.saturating_add((pill_span - icon_px) / 2),
                icon_px,
                (rail_w - icon_px) / 2,
                icon_px,
            );
            if let Some(h) = state.ui_icon_hash("media") {
                icons.push(RailIconDraw {
                    rect: icon_rect,
                    icon_hash: h,
                    fallback_badge: false,
                });
            }
        }

        if let Some(permille) = state.media_progress_permille {
            let bar_rect = if vertical {
                let bar_w = (btn_cross - 10).max(14);
                IntRect::new(
                    track_origin_cross.saturating_add((rail_w - bar_w) / 2),
                    ccur.saturating_add(pill_span).saturating_sub(5),
                    bar_w,
                    2,
                )
            } else {
                let bar_w = (pill_span - 16).max(0);
                IntRect::new(
                    ccur.saturating_add(8),
                    track_origin_cross
                        .saturating_add(btn_cross_inset)
                        .saturating_add(btn_cross)
                        .saturating_sub(4),
                    bar_w,
                    2,
                )
            };
            if bar_rect.width > 0 {
                meters.push(RailMeterBar {
                    track_rect: bar_rect,
                    fill_fraction: f32::from(permille.min(1000)) / 1000.0,
                    fill_rgba: if state.media_playing {
                        ctx.accent_f
                    } else {
                        ctx.muted_dot_f
                    },
                    track_rgba: ctx.trough_f,
                    axis: RailMeterAxis::Horizontal,
                });
            }
        }

        hit_boxes.push(RailHitBox {
            rect: pill_rect,
            target: RailHitTarget::MediaCapsule,
        });
        ccur = ccur.saturating_add(pill_span).saturating_add(2);
    }

    if state.show_activity_dots && state.mic_muted && center_end.saturating_sub(ccur) >= 16 {
        let ic = 14_i32;
        if let Some(h) = state.ui_icon_hash("mic_muted") {
            icons.push(RailIconDraw {
                rect: ctx.make_rect(ccur.saturating_add(2), ic, (rail_w - ic) / 2, ic),
                icon_hash: h,
                fallback_badge: false,
            });
        }
        ccur = ccur.saturating_add(20);
    }

    if state.show_activity_dots && state.idle_inhibited && center_end.saturating_sub(ccur) >= 16 {
        let ic = 14_i32;
        if let Some(h) = state.ui_icon_hash("awake") {
            icons.push(RailIconDraw {
                rect: ctx.make_rect(ccur.saturating_add(2), ic, (rail_w - ic) / 2, ic),
                icon_hash: h,
                fallback_badge: false,
            });
        }
        ccur = ccur.saturating_add(20);
    }

    for cap in state.custom_capsules.iter().take(4) {
        let cap_span = measure_capsule_span(&cap.text, vertical);
        let max_rem = center_end.saturating_sub(ccur);
        if max_rem < 20 {
            break;
        }
        let span = cap_span.min(max_rem);
        let cap_rect = ctx.make_rect(ccur, span, btn_cross_inset.saturating_add(2), pill_h);
        let target = RailHitTarget::CustomCapsule(cap.id.clone());
        let hovered = hovered_target == Some(&target);
        let bg = if cap.warn {
            if hovered { ctx.warn_f } else { ctx.warn_soft_f }
        } else if cap.active {
            if hovered {
                ctx.hover_f
            } else {
                ctx.accent_soft_f
            }
        } else if hovered {
            ctx.hover_f
        } else {
            ctx.subtle_cell_f
        };
        let fg = if cap.warn {
            if hovered {
                ctx.on_accent_u8
            } else {
                ctx.warn_u8
            }
        } else if cap.active {
            ctx.accent_u8
        } else {
            ctx.muted_u8
        };
        fills.push(RailFillRect {
            rect: cap_rect,
            radius_px: pill_r,
            rgba: bg,
        });
        let short_txt = sanitize_rail_text(&cap.text, if vertical { 2 } else { 32 });
        texts.push(RailTextDraw {
            rect: cap_rect,
            text: short_txt,
            logical_px: 10.0,
            bold: cap.warn || cap.active,
            mono: true,
            color_rgba: fg,
            align: RailTextAlign::Center,
        });
        hit_boxes.push(RailHitBox {
            rect: cap_rect,
            target,
        });
        ccur = ccur.saturating_add(span).saturating_add(2);
    }
}
