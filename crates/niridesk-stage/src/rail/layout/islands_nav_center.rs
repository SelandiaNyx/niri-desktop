//! Island 1 (Nav: brand + workspaces + column pips), Island 2 (Apps dock), and
//! Island 3 (Center Dynamic Island: clock + activity capsule).

use niridesk_ipc::stage::StageRailState;

use super::builder::{RailDrawCtx, RailDrawOut};
use super::types::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterAxis, RailMeterBar,
    RailTextAlign, RailTextDraw, rgb_to_f32,
};
use crate::layout::IntRect;

pub(super) fn emit_islands_nav_apps_center(ctx: &RailDrawCtx<'_>, out: &mut RailDrawOut<'_>) {
    let state: &StageRailState = ctx.state;
    let r = &ctx.theme.roles;
    let vertical = ctx.vertical;
    let rail_w = ctx.rail_w;
    let track_origin_cross = ctx.track_origin_cross;
    let inner_pad = ctx.inner_pad;
    let inner_r = ctx.inner_r;
    let divider_span = ctx.divider_span;
    let ws_slide_offset = ctx.ws_slide_offset;
    let btn_cross = ctx.btn_cross;
    let btn_cross_inset = ctx.btn_cross_inset;
    let hovered_target = ctx.hovered_target;
    let accent_f = ctx.accent_f;
    let accent_soft_f = ctx.accent_soft_f;
    let hover_f = ctx.hover_f;
    let subtle_cell_f = ctx.subtle_cell_f;
    let muted_dot_f = ctx.muted_dot_f;
    let trough_f = ctx.trough_f;
    let err_f = ctx.err_f;
    let warn_f = ctx.warn_f;
    let warn_soft_f = ctx.warn_soft_f;
    let ink_u8 = ctx.ink_u8;
    let muted_u8 = ctx.muted_u8;
    let on_accent_u8 = ctx.on_accent_u8;
    let accent_u8 = ctx.accent_u8;
    let warn_u8 = ctx.warn_u8;
    let brand_span = ctx.brand_span;
    let ws_widths = ctx.ws_widths;
    let ws_gap = ctx.ws_gap;
    let nav_pos = ctx.nav_pos;
    let nav_len = ctx.nav_len;
    let app_cell = ctx.app_cell;
    let app_gap = ctx.app_gap;
    let max_apps_budget = ctx.max_apps_budget;
    let apps_pos = ctx.apps_pos;
    let apps_len = ctx.apps_len;
    let show_apps_island = ctx.show_apps_island;
    let clock_inline_text = ctx.clock_inline_text.to_string();
    let media_visible = ctx.media_visible;
    let media_short_title = ctx.media_short_title.map(str::to_string);
    let media_span = ctx.media_span;
    let cast_visible = ctx.cast_visible;
    let center_has_activity = ctx.center_has_activity;
    let activity_span = ctx.activity_span;
    let center_pos = ctx.center_pos;
    let actual_center_len = ctx.actual_center_len;
    let make_rect = |a, b, c, d| ctx.make_rect(a, b, c, d);
    let push_divider = |fills: &mut Vec<RailFillRect>, pos: i32| ctx.push_divider(fills, pos);
    let push_icon_button_sized = |fills: &mut Vec<RailFillRect>, icons: &mut Vec<RailIconDraw>, hit_boxes: &mut Vec<RailHitBox>, pos: i32, span: i32, im: i32, ic: i32, slot: &str, target: RailHitTarget, active_bg: Option<[f32; 4]>, hover_bg: [f32; 4]| ctx.push_icon_button_sized(fills, icons, hit_boxes, pos, span, im, ic, slot, target, active_bg, hover_bg);
    let fills: &mut Vec<RailFillRect> = &mut *out.fills;
    let texts: &mut Vec<RailTextDraw> = &mut *out.texts;
    let icons: &mut Vec<RailIconDraw> = &mut *out.icons;
    let meters: &mut Vec<RailMeterBar> = &mut *out.meters;
    let hit_boxes: &mut Vec<RailHitBox> = &mut *out.hit_boxes;

    // =========================================================================
    // ISLAND 1: NAV (Brand SVG Emblem + Divider + Workspaces + Column Pips)
    // =========================================================================
    let mut cur = nav_pos + inner_pad;
    let (brand_major, brand_cross) = if vertical { (28, 28) } else { (40, 20) };
    push_icon_button_sized(
        fills,
        icons,
        hit_boxes,
        cur,
        brand_span,
        brand_major,
        brand_cross,
        "brand",
        RailHitTarget::Launcher,
        None,
        accent_soft_f,
    );
    cur += brand_span;
    if state.show_workspaces {
        push_divider(fills, cur);
        cur += divider_span;

        for (ws, &w_span) in state.workspaces.iter().take(10).zip(ws_widths.iter()) {
        if cur + w_span > nav_pos + nav_len - inner_pad + 2 {
            break;
        }
        let target = RailHitTarget::Workspace(ws.idx);
        let hovered = hovered_target == Some(&target);
        let is_empty = !ws.active && !ws.occupied;
        let cell_rect = make_rect(cur, w_span, btn_cross_inset, btn_cross);

        if ws.active {
            let slide_px = (ws_slide_offset * 4.0).round() as i32;
            let active_rect = make_rect(cur + slide_px, w_span, btn_cross_inset, btn_cross);
            fills.push(RailFillRect {
                rect: active_rect,
                radius_px: inner_r,
                rgba: accent_f,
            });
            let has_pips = ws.column_count > 1;
            let lbl_rect = if !vertical && has_pips {
                make_rect(cur + slide_px + 2, w_span - 12, btn_cross_inset, btn_cross)
            } else if vertical && has_pips {
                make_rect(cur + slide_px + 1, w_span - 8, btn_cross_inset, btn_cross)
            } else {
                active_rect
            };
            texts.push(RailTextDraw {
                rect: lbl_rect,
                text: match ws.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(name) if !vertical => {
                        let short: String = name.chars().take(3).collect();
                        format!("{}·{short}", ws.idx)
                    }
                    Some(_) => format!("{}·", ws.idx),
                    None => ws.idx.to_string(),
                },
                logical_px: 12.0,
                bold: true,
                mono: true,
                color_rgba: on_accent_u8,
                align: RailTextAlign::Center,
            });
            if has_pips {
                let pip_n = i32::from(ws.column_count.min(4));
                let pip_color = rgb_to_f32(r.on_accent.r, r.on_accent.g, r.on_accent.b, 0.85);
                if vertical {
                    let row_w = pip_n * 3 + (pip_n - 1) * 2;
                    let sx = track_origin_cross + (rail_w - row_w) / 2;
                    let py = cur + slide_px + w_span - 7;
                    for p in 0..pip_n {
                        fills.push(RailFillRect {
                            rect: IntRect::new(sx + p * 5, py, 3, 3),
                            radius_px: 1.5,
                            rgba: pip_color,
                        });
                    }
                } else {
                    let col_h = pip_n * 3 + (pip_n - 1) * 2;
                    let sy = track_origin_cross + (rail_w - col_h) / 2;
                    let px = cur + slide_px + w_span - 9;
                    for p in 0..pip_n {
                        fills.push(RailFillRect {
                            rect: IntRect::new(px, sy + p * 5, 3, 3),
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
                rgba: if hovered { hover_f } else { subtle_cell_f },
            });
            texts.push(RailTextDraw {
                rect: cell_rect,
                text: match ws.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(_) => format!("{}·", ws.idx),
                    None => ws.idx.to_string(),
                },
                logical_px: 11.5,
                bold: false,
                mono: true,
                color_rgba: ink_u8,
                align: RailTextAlign::Center,
            });
        } else {
            let dot_d = 6_i32;
            let dot_rect = make_rect(
                cur + (w_span - dot_d) / 2,
                dot_d,
                (rail_w - dot_d) / 2,
                dot_d,
            );
            fills.push(RailFillRect {
                rect: dot_rect,
                radius_px: 3.0,
                rgba: muted_dot_f,
            });
        }

            hit_boxes.push(RailHitBox {
                rect: cell_rect,
                target,
            });
            cur += w_span + ws_gap;
        }
    }

    // =========================================================================
    // ISLAND 2: RUNNING APPLICATIONS DOCK (Real HiDPI `.desktop` App Icons!)
    // =========================================================================
    if show_apps_island {
        let mut acur = apps_pos + inner_pad;
        let app_icon_px = 20_i32;
        for app in state.apps.iter().take(max_apps_budget) {
            if acur + app_cell > apps_pos + apps_len - inner_pad + 2 {
                break;
            }
            let target = RailHitTarget::AppWindow(app.window_id);
            let hovered = hovered_target == Some(&target);
            let app_rect = make_rect(acur, app_cell, btn_cross_inset, btn_cross);

            if app.focused || hovered {
                fills.push(RailFillRect {
                    rect: app_rect,
                    radius_px: inner_r,
                    rgba: if app.focused { accent_soft_f } else { hover_f },
                });
            }

            // Center the 20×20 real HiDPI app icon slightly shifted to leave crisp room for pips.
            let icon_cross_inset = if vertical {
                (rail_w - app_icon_px) / 2
            } else {
                (rail_w - app_icon_px) / 2 - 2
            };
            let icon_rect = make_rect(
                acur + (app_cell - app_icon_px) / 2,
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
                let monogram = if app.label.is_empty() {
                    app.app_id
                        .chars()
                        .next()
                        .map(|c| c.to_ascii_uppercase().to_string())
                        .unwrap_or_else(|| "·".to_string())
                } else {
                    app.label.clone()
                };
                texts.push(RailTextDraw {
                    rect: icon_rect,
                    text: monogram,
                    logical_px: 10.5,
                    bold: app.focused,
                    mono: true,
                    color_rgba: if app.focused { accent_u8 } else { ink_u8 },
                    align: RailTextAlign::Center,
                });
            }

            // Focused indicator bar OR multi-window pips (`1..=4` dots matching `running_apps.rs`).
            let pip_count = i32::from(app.window_count.clamp(1, 4));
            if pip_count > 1 {
                let total_w = pip_count * 3 + (pip_count - 1) * 2;
                let base_major = acur + (app_cell - total_w) / 2;
                for p in 0..pip_count {
                    let pip_rect = if vertical {
                        IntRect::new(track_origin_cross + 3, base_major + p * 5, 3, 3)
                    } else {
                        IntRect::new(base_major + p * 5, track_origin_cross + rail_w - 6, 3, 3)
                    };
                    fills.push(RailFillRect {
                        rect: pip_rect,
                        radius_px: 1.5,
                        rgba: if app.focused && p == 0 {
                            accent_f
                        } else {
                            muted_dot_f
                        },
                    });
                }
            } else if app.focused {
                let bar_rect = if vertical {
                    IntRect::new(track_origin_cross + 3, acur + 10, 3, 14)
                } else {
                    IntRect::new(acur + 11, track_origin_cross + rail_w - 6, 12, 3)
                };
                fills.push(RailFillRect {
                    rect: bar_rect,
                    radius_px: 1.5,
                    rgba: accent_f,
                });
            }

            hit_boxes.push(RailHitBox {
                rect: app_rect,
                target,
            });
            acur += app_cell + app_gap;
        }
    }

    // =========================================================================
    // ISLAND 3: CENTER DYNAMIC ISLAND (Clock + Recording / Focus / MPRIS / Dots)
    // =========================================================================
    {
        let mut ccur = center_pos + inner_pad;
        let clock_span = (actual_center_len
            - inner_pad * 2
            - if center_has_activity {
                divider_span + activity_span
            } else {
                0
            })
        .max(48);
        let clk_rect = make_rect(ccur, clock_span, btn_cross_inset, btn_cross);
        if hovered_target == Some(&RailHitTarget::Clock) {
            fills.push(RailFillRect {
                rect: clk_rect,
                radius_px: inner_r,
                rgba: hover_f,
            });
        }
        if vertical {
            // Classic 3-line stacked vertical clock: HH / MM / Day
            let (hh, mm) = state
                .clock_primary
                .split_once(':')
                .unwrap_or((&state.clock_primary, ""));
            let hh_top = if state.clock_secondary.is_some() { ccur + 2 } else { ccur + 4 };
            let mm_top = if state.clock_secondary.is_some() { ccur + 19 } else { ccur + 21 };
            let hh_rect = IntRect::new(track_origin_cross + 2, hh_top, rail_w - 4, 18);
            let mm_rect = IntRect::new(track_origin_cross + 2, mm_top, rail_w - 4, 16);
            texts.push(RailTextDraw {
                rect: hh_rect,
                text: hh.to_string(),
                logical_px: 13.0,
                bold: true,
                mono: true,
                color_rgba: ink_u8,
                align: RailTextAlign::Center,
            });
            if !mm.is_empty() {
                texts.push(RailTextDraw {
                    rect: mm_rect,
                    text: mm.to_string(),
                    logical_px: 12.0,
                    bold: false,
                    mono: true,
                    color_rgba: muted_u8,
                    align: RailTextAlign::Center,
                });
            }
            if let Some(ref sec) = state.clock_secondary {
                let day_rect = IntRect::new(track_origin_cross + 2, ccur + 36, rail_w - 4, 14);
                texts.push(RailTextDraw {
                    rect: day_rect,
                    text: sec.clone(),
                    logical_px: 9.0,
                    bold: false,
                    mono: false,
                    color_rgba: muted_u8,
                    align: RailTextAlign::Center,
                });
            }
        } else {
            // Sleek horizontal inline clock: `HH:MM · Day`
            texts.push(RailTextDraw {
                rect: clk_rect,
                text: clock_inline_text,
                logical_px: 12.5,
                bold: true,
                mono: true,
                color_rgba: ink_u8,
                align: RailTextAlign::Center,
            });
        }
        hit_boxes.push(RailHitBox {
            rect: clk_rect,
            target: RailHitTarget::Clock,
        });
        ccur += clock_span;

        if center_has_activity {
            push_divider(fills, ccur);
            ccur += divider_span;

            if state.recording_active {
                let rec_span = if vertical { 24 } else { 60 };
                let rec_rect = make_rect(ccur, rec_span, btn_cross_inset + 2, btn_cross - 4);
                fills.push(RailFillRect {
                    rect: rec_rect,
                    radius_px: (btn_cross as f32 - 4.0) * 0.5,
                    rgba: err_f,
                });
                let rec_txt = match state.recording_label.as_deref() {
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
                ccur += rec_span + 2;
            }

            if cast_visible {
                let cast_span = if vertical { 24 } else { 64 };
                let cast_rect = make_rect(ccur, cast_span, btn_cross_inset + 2, btn_cross - 4);
                let is_hovered = hovered_target == Some(&RailHitTarget::CastPill);
                let cast_bg = if state.active_cast_dynamic {
                    if is_hovered { accent_f } else { accent_soft_f }
                } else if is_hovered {
                    warn_f
                } else {
                    warn_soft_f
                };
                fills.push(RailFillRect {
                    rect: cast_rect,
                    radius_px: (btn_cross as f32 - 4.0) * 0.5,
                    rgba: cast_bg,
                });
                let cast_fg = if is_hovered {
                    on_accent_u8
                } else if state.active_cast_dynamic {
                    accent_u8
                } else {
                    warn_u8
                };
                let cast_txt = if vertical {
                    state.active_cast_count.min(9).to_string()
                } else if let Some(lbl) = state.active_cast_label.as_deref() {
                    lbl.to_string()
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
                ccur += cast_span + 2;
            }

            if let Some(ref timer) = state.focus_timer_label {
                let tm_span = if vertical { 32 } else { 56 };
                let tm_rect = make_rect(ccur, tm_span, btn_cross_inset, btn_cross);
                fills.push(RailFillRect {
                    rect: tm_rect,
                    radius_px: inner_r,
                    rgba: accent_soft_f,
                });
                texts.push(RailTextDraw {
                    rect: tm_rect,
                    text: timer.clone(),
                    logical_px: 10.0,
                    bold: true,
                    mono: true,
                    color_rgba: accent_u8,
                    align: RailTextAlign::Center,
                });
                hit_boxes.push(RailHitBox {
                    rect: tm_rect,
                    target: RailHitTarget::QuickDeck,
                });
                ccur += tm_span + 2;
            }

            if media_visible {
                let max_rem = (center_pos + actual_center_len - inner_pad - ccur).max(24);
                let pill_span = media_span.min(max_rem);
                let pill_rect = make_rect(ccur, pill_span, btn_cross_inset, btn_cross);
                let is_hovered = hovered_target == Some(&RailHitTarget::MediaCapsule);
                let fill_rgba = if state.media_island_open || state.media_playing {
                    accent_soft_f
                } else if is_hovered {
                    hover_f
                } else {
                    subtle_cell_f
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
                    let icon_rect = make_rect(ccur + 7, icon_px, icon_cross_inset, icon_px);
                    if let Some(h) = state.ui_icon_hash("media") {
                        icons.push(RailIconDraw {
                            rect: icon_rect,
                            icon_hash: h,
                            fallback_badge: false,
                        });
                    }
                    if let Some(ref short) = media_short_title {
                        let txt_x = ccur + 24;
                        let txt_w = (pill_span - 30).max(16);
                        let txt_rect =
                            make_rect(txt_x, txt_w, btn_cross_inset, (btn_cross - 3).max(14));
                        texts.push(RailTextDraw {
                            rect: txt_rect,
                            text: short.clone(),
                            logical_px: 10.5,
                            bold: state.media_playing,
                            mono: false,
                            color_rgba: if state.media_playing {
                                ink_u8
                            } else {
                                muted_u8
                            },
                            align: RailTextAlign::Center,
                        });
                    }
                } else {
                    let icon_rect = make_rect(
                        ccur + (pill_span - icon_px) / 2,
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
                            track_origin_cross + (rail_w - bar_w) / 2,
                            ccur + pill_span - 5,
                            bar_w,
                            2,
                        )
                    } else {
                        let bar_w = (pill_span - 16).max(14);
                        IntRect::new(
                            ccur + 8,
                            track_origin_cross + btn_cross_inset + btn_cross - 4,
                            bar_w,
                            2,
                        )
                    };
                    meters.push(RailMeterBar {
                        track_rect: bar_rect,
                        fill_fraction: f32::from(permille.min(1000)) / 1000.0,
                        fill_rgba: if state.media_playing {
                            accent_f
                        } else {
                            muted_dot_f
                        },
                        track_rgba: trough_f,
                        axis: RailMeterAxis::Horizontal,
                    });
                }

                hit_boxes.push(RailHitBox {
                    rect: pill_rect,
                    target: RailHitTarget::MediaCapsule,
                });
                ccur += pill_span + 2;
            }

            if state.show_activity_dots && state.mic_muted {
                let ic = 14_i32;
                if let Some(h) = state.ui_icon_hash("mic_muted") {
                    icons.push(RailIconDraw {
                        rect: make_rect(ccur + 2, ic, (rail_w - ic) / 2, ic),
                        icon_hash: h,
                        fallback_badge: false,
                    });
                }
                ccur += 20;
            }

            if state.show_activity_dots && state.idle_inhibited {
                let ic = 14_i32;
                if let Some(h) = state.ui_icon_hash("awake") {
                    icons.push(RailIconDraw {
                        rect: make_rect(ccur + 2, ic, (rail_w - ic) / 2, ic),
                        icon_hash: h,
                        fallback_badge: false,
                    });
                }
                ccur += 20;
            }

            for cap in state.custom_capsules.iter().take(4) {
                let cap_span = if vertical {
                    24
                } else {
                    let text_w: i32 = cap
                        .text
                        .chars()
                        .map(|c| if c.is_ascii() { 7 } else { 11 })
                        .sum();
                    (text_w + 14).clamp(44, 112)
                };
                let max_rem = center_pos + actual_center_len - inner_pad - ccur;
                if max_rem < 20 {
                    break;
                }
                let span = cap_span.min(max_rem);
                let cap_rect = make_rect(ccur, span, btn_cross_inset + 2, btn_cross - 4);
                let target = RailHitTarget::CustomCapsule(cap.id.clone());
                let hovered = hovered_target == Some(&target);
                let bg = if cap.warn {
                    if hovered { warn_f } else { warn_soft_f }
                } else if cap.active {
                    if hovered { hover_f } else { accent_soft_f }
                } else if hovered {
                    hover_f
                } else {
                    subtle_cell_f
                };
                let fg = if cap.warn {
                    if hovered { on_accent_u8 } else { warn_u8 }
                } else if cap.active {
                    accent_u8
                } else {
                    muted_u8
                };
                fills.push(RailFillRect {
                    rect: cap_rect,
                    radius_px: (btn_cross as f32 - 4.0) * 0.5,
                    rgba: bg,
                });
                let short_txt = if vertical {
                    cap.text.chars().take(2).collect()
                } else {
                    cap.text.clone()
                };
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
                ccur += span + 2;
            }
        }
    }

}
